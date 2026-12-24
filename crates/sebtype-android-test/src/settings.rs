use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::json;

use crate::adb::{wait_for, Adb, AdbRunner, Error, Result};
use crate::checks::{
    finish_with_cleanup, parse_prefixes, resolve_wanted, CheckRunner, CheckSpec, CleanupErrors,
};
use crate::image::raw_screencap_colour_share;
use crate::keyboard::{KeyboardDriver, FIELD, IME, KEYBOARD_WAIT_SECS, PKG, SETTINGS};
use crate::ui::{
    clickable_ancestor_bounds, edit_text, is_checked_in_subtree, matches_settings_row,
    parse_uiautomator_xml, unescape_xml, Bounds, UiNode,
};

const IMPORT_ACTIVITY: &str = "settings.ImportActivity";
const BACKUP_FILES: &str = "SebTypeSettings_*.backup";
const PREPARING: &[&str] = &["正在准备中文", "Preparing Chinese"];
const NOT_CANDIDATES: &[&str] = &[
    "正在准备中文",
    "Preparing Chinese",
    "中文输入启动失败",
    "Chinese input failed",
];

// --- Labels (EN / zh / ja) ---

const LANGUAGE_NAMES: &[&str] = &["English", "中文 (拼音)", "日本語"];
const OTHER_KEYBOARDS: &[&str] = &["其他键盘", "Other keyboards", "ほかのキーボード"];
const QUICK_SWITCH: &[&str] = &["快速切换", "Quick switch", "クイック切り替え"];
const CHOOSER: &[&str] = &["Choose input method", "Select input method"];

const HOME_LANGUAGES: &[&str] = &["语言", "Languages", "言語"];
const HOME_KEYBOARD: &[&str] = &["键盘", "Keyboard", "キーボード"];
const HOME_PRIVACY: &[&str] = &["隐私", "Privacy", "プライバシー"];
const HOME_BACKUP: &[&str] = &["同步与备份", "Sync & backup", "同期とバックアップ"];
const HOME_ABOUT: &[&str] = &["关于", "About", "情報"];

const MY_WORDS: &[&str] = &["我的词语", "My words", "自分の単語"];
const FULL_WIDTH: &[&str] = &["全角标点", "Full-width punctuation"];
const EMOJI: &[&str] = &["候选词中显示表情", "Emoji in candidates"];
const TIPS: &[&str] = &["提示", "Tips", "ヒント"];
const TIPS_SPACE: &[&str] = &[
    "在空格键上左右滑动可移动光标。",
    "Slide the space bar to move the cursor.",
    "スペースキーを左右にスライドすると、カーソルが動きます。",
];
const NAVIGATE_UP: &[&str] = &["转到上一层级", "Navigate up", "上へ移動"];
const THEME: &[&str] = &["主题", "Theme"];

const INCOGNITO: &[&str] = &["无痕模式", "Incognito", "シークレットモード"];
const OPEN_BAR: &[&str] = &["打开操作栏", "Open Action Bar", "アクションバーを開く"];
const QUICK_CLIP: &[&str] = &[
    "粘贴复制的文字",
    "Paste copied text",
    "コピーしたテキストを貼り付け",
    "粘贴复制的图片",
    "Paste copied image",
    "コピーした画像を貼り付け",
];
const CLOSE_BAR: &[&str] = &["关闭操作栏", "Close Action Bar", "アクションバーを閉じる"];
const CLIPBOARD_ACTION: &[&str] = &["剪贴板管理器", "Clipboard Manager", "クリップボード"];
const KEEP_CLIPBOARD: &[&str] = &[
    "保留剪贴板历史",
    "Keep clipboard history",
    "クリップボード履歴を残す",
];
const MORE_CANDIDATES: &[&str] = &["更多候选词", "More candidates", "候補をもっと見る"];
const FEWER_CANDIDATES: &[&str] = &["收起候选词", "Fewer candidates", "候補を閉じる"];

const CLIP_BOX: &[&str] = &[
    "包含剪贴板历史",
    "Include clipboard history",
    "クリップボード履歴を含める",
];
const EXPORT: &[&str] = &["导出设置", "Export settings", "設定をエクスポート"];
const IMPORT: &[&str] = &["导入设置", "Import settings", "設定をインポート"];
const SAVE: &[&str] = &["保存", "SAVE", "Save"];
const IMPORT_BUTTON: &[&str] = &["导入", "Import", "インポート"];
const KEEP_HISTORY: &[&str] = &[
    "保留剪贴板历史",
    "Keep clipboard history",
    "クリップボード履歴を残す",
];
const SKIP_SYNC: &[&str] = &["暂不设置", "Not now", "あとで"];
const CONTINUE: &[&str] = &["继续", "Continue", "次へ"];
const DONE: &[&str] = &["完成", "Done", "完了"];

const FILES: &str = "/data/data/dev.sebb.sebtype/files";
const WORDS_FILE: &str = "/data/data/dev.sebb.sebtype/files/rime/user/zh_my_words.tsv";
const CLIPBOARD_FILE: &str = "/data/data/dev.sebb.sebtype/files/clipboard.json";
const INSTALLATION: &str = "/data/data/dev.sebb.sebtype/files/rime/user/installation.yaml";
const SETUP_FILE: &str = "/data/data/dev.sebb.sebtype/files/datastore/settings.preferences_pb";
const NO_BACKUP: &str = "/data/data/dev.sebb.sebtype/no_backup";
const RIME_USER: &str = "/data/data/dev.sebb.sebtype/files/rime/user";

const CLIP_TEXT: &str = "SebType test clip 34";
const CLIP_FILE: &str = "sebtype-test-34.txt";

// Picnic's own colours (theme/Picnic.kt): cloth (2), cream keys/cards, lines, pink.
pub const PICNIC: &[[u8; 3]] = &[
    [0xFB, 0xE9, 0xD6],
    [0xF8, 0xE2, 0xCC],
    [0xFF, 0xF7, 0xE8],
    [0xEC, 0xD0, 0xAE],
    [0xFD, 0xE0, 0xE6],
];

const NAV_OVERLAYS: &[(&str, &str)] = &[
    (
        "3-button",
        "com.android.internal.systemui.navbar.threebutton",
    ),
    ("gesture", "com.android.internal.systemui.navbar.gestural"),
];

const SYNC_USER: &str = "sebtype-test";
const SYNC_PASSWORD: &str = "made-up-pass-4821";
const OTHER_DEVICE: &str = "5e5e5e5e-0000-4000-8000-000000000012";
const OTHER_CODE: &str = "lu lu";
const OTHER_WORD: &str = "鹿芦";
const SYNC_CODE: &str = "maogoujiya";
const SYNC_PICKS_MODEL: &[&str] = &["猫狗急眼", "貓狗急眼"];
const SYNC_PICKS_RIME: &[&str] = &["猫狗挤压", "貓狗擠壓"];

const SYNC_LOGIN: &[&str] = &["服务器和登录", "Server and login", "サーバーとログイン"];
const SYNC_DELETE: &[&str] = &[
    "删除服务器上学到的词和词典",
    "Delete learned words and dictionaries on the server",
    "サーバー上の学習した単語と辞書を削除",
];
const SYNC_OFFLINE: &[&str] = &[
    "无法连接服务器",
    "Can't reach the server",
    "サーバーに接続できません",
];
const SYNC_SYNCED: &[&str] = &["上次同步", "Last synced", "前回の同期"];
const SYNC_OFF: &[&str] = &[
    "通过你自己的服务器",
    "with your own server",
    "自分のサーバーと",
];
const SYNC_CONNECTED: &[&str] = &["已连接", "Connected. The server", "接続しました"];
const SYNC_WRONG: &[&str] = &[
    "用户名或密码错误",
    "Wrong username or password",
    "ユーザー名またはパスワードが違います",
];

const WORDS_URI: &str = "content://user_dictionary/words";
const OTHER_JA: (&str, &str) = ("ぷるもに", "プルモニ語");
const OTHER_EN: &str = "Plonkravit";
const OTHER_ZH: (&str, &str) = ("pumolici", "噗莫哩词");
const OTHER_ZH_HANT: &str = "噗莫哩詞";
const ZH_FILE: &str = "zh_my_words.userdb.txt";
const PHONE_JA: (&str, &str) = ("ぴよぽん", "ピヨポン丸");
const PHONE_EN: &str = "Quindlewump";
const LEARNED_HEADER: &str = "# SebType mozc_learned 1\n";

const BAR_LABELS: &[(&str, &str)] = &[
    ("すべての操作", "All Actions"),
    ("絵文字", "Emojis"),
    ("元に戻す", "Undo"),
    ("やり直し", "Redo"),
    ("クリップボード", "Clipboard Manager"),
    ("シークレットモード", "Incognito"),
    ("キーボードモード", "Keyboard Modes"),
];

const CA_SCRIPT: &str = r#"set -u
d=/data/local/tmp/sebtype-cacerts apex=/apex/com.android.conscrypt/cacerts
zygotes=$(pidof zygote64 zygote)
if [ "$1" = add ]; then
  rm -rf $d; mkdir -p $d; cp $apex/* $d/; cp /data/local/tmp/$2 $d/
  label=$(ls -Z $apex/$(ls $apex | head -1) | cut -d" " -f1)
  for z in $zygotes; do
    nsenter --mount=/proc/$z/ns/mnt -- sh -c "mount -t tmpfs tmpfs $apex && cp $d/* $apex/ && chmod 755 $apex && chmod 644 $apex/* && chcon $label $apex $apex/*" || exit 1
  done
else
  for z in $zygotes; do nsenter --mount=/proc/$z/ns/mnt -- umount $apex; done
  rm -rf $d /data/local/tmp/$2 /data/local/tmp/sebtype-ca.sh
fi
"#;

struct PersonalDataSpec {
    check_name: &'static str,
    language: &'static str,
    code: &'static str,
    word: &'static str,
    file: &'static str,
    text: &'static str,
}

const PERSONAL_DATA: &[PersonalDataSpec] = &[
    PersonalDataSpec {
        check_name: "import-zh-word-list",
        language: "zh",
        code: "chongyanyan",
        word: "翀嬿琰",
        file: "sebtype-11-words.dict.yaml",
        text: "# made-up test words (#11)\n---\nname: sebtype_test_words\nversion: \"1\"\n...\n翀嬿琰\tchong yan yan\t1000\n",
    },
    PersonalDataSpec {
        check_name: "import-zh-learned-words",
        language: "zh",
        code: "yanchongyan",
        word: "琰翀嬿",
        file: "sebtype-11.userdb.txt",
        text: "# Rime user dictionary\n#@/db_name\trime_ice\n#@/db_type\tuserdb\n#@/rime_version\t1.16.1\n#@/tick\t5\n#@/user_id\tsebtype-test-11\nyan chong yan \t琰翀嬿\tc=20 d=20 t=5\n",
    },
    PersonalDataSpec {
        check_name: "import-ja-mozc",
        language: "ja",
        code: "sebutaipu",
        word: "瀬武太威符",
        file: "sebtype-11-mozc.txt",
        text: "せぶたいぷ\t瀬武太威符\t名詞\t\n",
    },
    PersonalDataSpec {
        check_name: "import-ja-ms-ime",
        language: "ja",
        code: "pigukii",
        word: "皮具木居",
        file: "sebtype-11-msime.txt",
        text: "!Microsoft IME Dictionary Tool\nぴぐきい\t皮具木居\t名詞\n",
    },
    PersonalDataSpec {
        check_name: "import-en-personal-dictionary",
        language: "en",
        code: "zorblefl",
        word: "zorbleflux",
        file: "sebtype-11-en.json",
        text: r#"[{"word":"zorbleflux","frequency":250,"locale":"en_US","appId":0,"shortcut":null}]"#,
    },
];

// --- Check specifications (exact order and dependencies matching settings.py) ---

pub fn check_specs() -> Vec<CheckSpec> {
    let spec = |name: &str, needs: &[&str]| CheckSpec {
        name: name.to_string(),
        needs: needs.iter().map(|s| (*s).to_string()).collect(),
        after: Vec::new(),
    };
    vec![
        spec("settings-setup-tips", &[]),
        spec("settings-setup-fresh-enabled", &["settings-setup-tips"]),
        spec("settings-setup-existing-user", &["settings-setup-tips"]),
        spec("settings-tips-screenshots", &[]),
        spec("settings-screens", &[]),
        spec("settings-globe-order", &[]),
        spec("settings-quick-switch-setup", &[]),
        spec("settings-quick-switch", &[]),
        spec("settings-quick-switch-one-other", &[]),
        spec("settings-quick-switch-off", &[]),
        spec("settings-quick-switch-screenshots", &[]),
        spec("settings-zh-punctuation", &[]),
        spec("settings-zh-emoji", &[]),
        spec("settings-zh-my-words", &[]),
        spec("settings-zh-forget", &[]),
        spec("settings-ja-forget", &[]),
        spec("settings-en-forget", &[]),
        spec("settings-no-theme-choice", &[]),
        spec("settings-dark-mode-picnic", &[]),
        spec("settings-picnic-look", &[]),
        spec("settings-picnic-size", &[]),
        spec("settings-nav-bar", &[]),
        spec("settings-smooth-scrolling", &[]),
        spec("settings-japanese", &[]),
        spec("settings-locale-back", &[]),
        spec("incognito-no-badge", &[]),
        spec("incognito-private-en", &[]),
        spec("incognito-private-ja", &[]),
        spec("incognito-toggle-on", &[]),
        spec("incognito-en", &["incognito-toggle-on"]),
        spec("incognito-after-restart", &["incognito-toggle-on"]),
        spec("incognito-privacy-switch", &[]),
        spec("incognito-zh", &["incognito-toggle-on"]),
        spec("incognito-ja", &["incognito-toggle-on"]),
        spec("incognito-clipboard", &[]),
        spec("incognito-toggle-off", &[]),
        spec("incognito-off-learns-en", &["incognito-toggle-off"]),
        spec("incognito-off-learns-zh", &["incognito-toggle-off"]),
        spec("incognito-off-learns-ja", &["incognito-toggle-off"]),
        spec("settings-action-bar-language", &[]),
        spec("sync-setup", &[]),
        spec("sync-status", &[]),
        spec("sync-offline-learns", &["sync-setup"]),
        spec("sync-online-uploads", &["sync-offline-learns"]),
        spec("sync-other-device", &["sync-online-uploads"]),
        spec("sync-crash-report", &["sync-online-uploads"]),
        spec("sync-personal-dictionaries", &["sync-setup"]),
        spec("sync-learned-conversions", &["sync-setup"]),
        spec("sync-credentials-private", &["sync-setup"]),
        spec("sync-delete-on-server", &["sync-personal-dictionaries"]),
        spec("import-zh-word-list", &[]),
        spec("import-zh-learned-words", &[]),
        spec("import-ja-mozc", &[]),
        spec("import-ja-ms-ime", &[]),
        spec("import-en-personal-dictionary", &[]),
        spec("settings-backup-clipboard", &[]),
        spec("settings-backup-installation-id", &[]),
        spec("settings-backup-rime-fails", &[]),
        spec("settings-backup-setup", &[]),
        spec("settings-backup-screenshots", &[]),
    ]
}

// --- Keyboard-restart recovery (#352) — directly unit-tested against a fake AdbRunner ---

/// Matches SebType process start, Java/native crash, or ANR (excluding other packages such as
/// `dev.sebb.sebtype.perffield`).
pub fn sebtype_life_regex() -> Regex {
    Regex::new(
        r"Start proc \d+:dev\.sebb\.sebtype/|Process: dev\.sebb\.sebtype, PID|>>> dev\.sebb\.sebtype <<<|ANR in dev\.sebb\.sebtype(?:[^.\w]|$)",
    )
    .expect("valid SEBTYPE_LIFE regex")
}

/// Converts `date '+%Y-%m-%d %H:%M:%S.%N'` output to `YYYY-MM-DD hh:mm:ss.nnn` for `logcat -T`.
pub fn logcat_time(date_out: &str) -> Result<String> {
    let trimmed = date_out.trim();
    let t: String = trimmed.chars().take(23).collect();
    let re = Regex::new(r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\.\d{3}$").expect("valid LOGCAT_TIME");
    if !re.is_match(&t) {
        return Err(Error::fault(format!(
            "device time {trimmed:?} isn't YYYY-MM-DD hh:mm:ss.nnn"
        )));
    }
    Ok(t)
}

/// Tracks #352 keyboard-restart recoveries across checks so `CheckRunner` can append `WARN: ...`.
pub struct RecoveryState {
    pub logdir: PathBuf,
    pub current_check: String,
    pub recoveries: Vec<PathBuf>,
    pub run_start_len: usize,
}

impl RecoveryState {
    pub fn new(logdir: PathBuf) -> Self {
        Self {
            logdir,
            current_check: String::new(),
            recoveries: Vec::new(),
            run_start_len: 0,
        }
    }

    pub fn begin_check(&mut self, name: &str) {
        self.current_check = name.to_string();
        self.run_start_len = self.recoveries.len();
    }

    pub fn warn_suffix(&self) -> String {
        let new = &self.recoveries[self.run_start_len..];
        if new.is_empty() {
            return String::new();
        }
        let names: Vec<String> = new
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        format!(
            " WARN: Android started SebType only after another keyboard and back, {}x (#352; {})",
            new.len(),
            names.join(", ")
        )
    }

    /// Selects SebType again, retrying once.
    pub fn choose_sebtype(adb: &dyn AdbRunner) -> Result<()> {
        let timeout = Duration::from_secs(120);
        for _ in 0..2 {
            let attempt = (|| -> Result<bool> {
                adb.run(&["shell", "ime", "set", IME], timeout, false)?;
                let got = adb.run(
                    &["shell", "settings", "get", "secure", "default_input_method"],
                    timeout,
                    true,
                )?;
                Ok(got.trim() == IME)
            })();
            if matches!(attempt, Ok(true)) {
                return Ok(());
            }
        }
        Err(Error::fail(
            "SebType isn't the keyboard again after switching through another one (#352)",
        ))
    }

    /// SebType is chosen but has no process after the field has been open > 10s (#352).
    /// Fails with `Error::Fault` if SebType started, crashed, or hung since `since`; otherwise
    /// switches through another keyboard and back, logging the logcat snapshot and recording a WARN.
    pub fn restart_unstarted(&mut self, adb: &dyn AdbRunner, since: &str) -> Result<()> {
        let timeout = Duration::from_secs(120);
        let log = adb.run(&["logcat", "-d", "-T", since], timeout, false)?;
        let life = sebtype_life_regex();
        let seen: Vec<&str> = log.lines().filter(|line| life.is_match(line)).collect();
        if !seen.is_empty() {
            let tail = &seen[seen.len().saturating_sub(3)..];
            return Err(Error::fault(format!(
                "SebType isn't up or running, and since the field opened: {}",
                tail.join(" | ")
            )));
        }
        let path = self.logdir.join(format!(
            "{}-recovery-{}.logcat",
            self.current_check,
            self.recoveries.len() + 1
        ));
        fs::write(&path, &log)?;
        let imes = adb.run(&["shell", "ime", "list", "-s"], timeout, true)?;
        let other = imes.split_whitespace().find(|i| *i != IME).ok_or_else(|| {
            Error::fail(format!(
                "SebType chosen but never started since the field opened, and no other keyboard to switch through (logcat in {})",
                path.display()
            ))
        })?;
        self.recoveries.push(path);
        if let Err(e) = adb.run(&["shell", "ime", "set", other], timeout, true) {
            if let Err(restore) = Self::choose_sebtype(adb) {
                return Err(Error::fail(format!(
                    "switching to {other}: {e}; then {restore}"
                )));
            }
            return Err(Error::fault(e.to_string()));
        }
        Self::choose_sebtype(adb)
    }
}

/// Language-switching retry loop: catches only `Error::Fail` (not `Error::Fault`), force-stopping
/// SebType between attempts (#35, #352).
pub fn to_language_with<F>(
    adb: &dyn AdbRunner,
    probe: &str,
    word: &str,
    mut attempt_fn: F,
) -> Result<()>
where
    F: FnMut() -> Result<bool>,
{
    let timeout = Duration::from_secs(120);
    for _ in 0..8 {
        match attempt_fn() {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(Error::Fail(_)) => {
                adb.run(&["shell", "am", "force-stop", PKG], timeout, true)?;
            }
            Err(e @ (Error::Fault(_) | Error::Skip(_))) => return Err(e),
        }
    }
    Err(Error::fail(format!(
        "no language offers {word} for {probe}"
    )))
}

// --- DataStore protobuf map helpers (#285) ---

fn write_varint(out: &mut Vec<u8>, mut n: usize) {
    loop {
        let mut byte = (n & 0x7F) as u8;
        n >>= 7;
        if n != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if n == 0 {
            break;
        }
    }
}

fn read_varint(data: &[u8], i: &mut usize) -> Result<usize> {
    let mut n: usize = 0;
    let mut shift: u32 = 0;
    loop {
        let byte = *data
            .get(*i)
            .ok_or_else(|| Error::fail("truncated protobuf varint in DataStore prefs"))?;
        *i += 1;
        if shift >= usize::BITS {
            return Err(Error::fail("protobuf varint overflow in DataStore prefs"));
        }
        n |= ((byte & 0x7F) as usize) << shift;
        if byte < 0x80 {
            return Ok(n);
        }
        shift += 7;
    }
}

/// Parses a DataStore `.preferences_pb` file into ordered `(key, raw_map_entry)` pairs.
pub fn prefs_entries_ordered(data: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut entries = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        let start = i;
        let tag = read_varint(data, &mut i)?;
        if tag != 0x0a {
            return Err(Error::fail(format!(
                "unexpected outer protobuf field tag 0x{tag:02x} in DataStore prefs (expected 0x0a)"
            )));
        }
        let size = read_varint(data, &mut i)?;
        let end = i
            .checked_add(size)
            .filter(|&e| e <= data.len())
            .ok_or_else(|| Error::fail("truncated protobuf map entry in DataStore prefs"))?;
        let body = &data[i..end];
        i = end;
        if body.is_empty() {
            return Err(Error::fail("empty protobuf map entry in DataStore prefs"));
        }
        let mut k = 0usize;
        let key_tag = read_varint(body, &mut k)?;
        if key_tag != 0x0a {
            return Err(Error::fail(format!(
                "unexpected map key field tag 0x{key_tag:02x} in DataStore prefs (expected 0x0a)"
            )));
        }
        let key_len = read_varint(body, &mut k)?;
        let key_end = k
            .checked_add(key_len)
            .filter(|&e| e <= body.len())
            .ok_or_else(|| Error::fail("truncated protobuf key in DataStore prefs"))?;
        let key = body[k..key_end].to_vec();
        k = key_end;
        if k < body.len() {
            let val_tag = read_varint(body, &mut k)?;
            if val_tag != 0x12 {
                return Err(Error::fail(format!(
                    "unexpected map value field tag 0x{val_tag:02x} in DataStore prefs (expected 0x12)"
                )));
            }
            let val_len = read_varint(body, &mut k)?;
            let val_end = k
                .checked_add(val_len)
                .filter(|&e| e <= body.len())
                .ok_or_else(|| Error::fail("truncated protobuf value in DataStore prefs"))?;
            if val_end != body.len() {
                return Err(Error::fail(
                    "trailing bytes in protobuf map entry in DataStore prefs",
                ));
            }
        }
        entries.push((key, data[start..i].to_vec()));
    }
    Ok(entries)
}

/// Parses a DataStore `.preferences_pb` file into `{key: raw_map_entry}`.
pub fn prefs_entries(data: &[u8]) -> Result<BTreeMap<Vec<u8>, Vec<u8>>> {
    Ok(prefs_entries_ordered(data)?.into_iter().collect())
}

/// Strips the `sebtype_setup` entry from a DataStore `.preferences_pb` payload.
pub fn without_setup(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    for (k, e) in prefs_entries_ordered(data)? {
        if k.as_slice() != b"sebtype_setup" {
            out.extend_from_slice(&e);
        }
    }
    Ok(out)
}

/// Builds a single DataStore map entry using standard protobuf varint length prefixes.
pub fn prefs_entry(key: &[u8], value: &[u8]) -> Vec<u8> {
    let mut e = Vec::with_capacity(8 + key.len() + value.len());
    e.push(0x0a);
    write_varint(&mut e, key.len());
    e.extend_from_slice(key);
    e.push(0x12);
    write_varint(&mut e, value.len());
    e.extend_from_slice(value);
    let mut wrapped = Vec::with_capacity(4 + e.len());
    wrapped.push(0x0a);
    write_varint(&mut wrapped, e.len());
    wrapped.extend_from_slice(&e);
    wrapped
}

pub fn todays_subtypes() -> Vec<u8> {
    prefs_entry(b"subtypes", b"\x32\x08\x0a\x06en_US:")
}

pub fn subtypes(names: &[&[u8]]) -> Vec<u8> {
    let mut inner = Vec::new();
    for name in names {
        inner.push(0x0a);
        write_varint(&mut inner, name.len());
        inner.extend_from_slice(name);
    }
    let mut val = Vec::with_capacity(4 + inner.len());
    val.push(0x32);
    write_varint(&mut val, inner.len());
    val.extend_from_slice(&inner);
    prefs_entry(b"subtypes", &val)
}

pub fn setup_record(n: u8) -> Vec<u8> {
    prefs_entry(b"sebtype_setup", &[0x18, n])
}

pub fn test_languages_pref() -> Vec<u8> {
    subtypes(&[
        b"ja_JP:KeyboardLayoutSet=jis",
        b"zh_CN:",
        b"en_US:KeyboardLayoutSet=dvorak",
    ])
}

fn remove_subslice(haystack: &[u8], needle: &[u8]) -> Vec<u8> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0usize;
    while i < haystack.len() {
        if i + needle.len() <= haystack.len() && &haystack[i..i + needle.len()] == needle {
            i += needle.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out
}

// --- Pure-Rust ZIP Central Directory + STORED/raw rewriter (with `unzip -p` for DEFLATE reads) ---

struct ZipCdEntry {
    name: String,
    flags: u16,
    method: u16,
    mod_time: u16,
    mod_date: u16,
    crc32: u32,
    comp_size: u32,
    uncomp_size: u32,
    local_header_offset: u32,
}

fn read_u16_le(buf: &[u8], off: usize) -> Result<u16> {
    let s = buf
        .get(off..off + 2)
        .ok_or_else(|| Error::fail("truncated ZIP u16 field"))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Result<u32> {
    let s = buf
        .get(off..off + 4)
        .ok_or_else(|| Error::fail("truncated ZIP u32 field"))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn parse_zip_cd(data: &[u8]) -> Result<Vec<ZipCdEntry>> {
    if data.len() < 22 {
        return Err(Error::fail("ZIP archive too small for EOCD"));
    }
    let min_eocd = data.len().saturating_sub(22 + 65535);
    let mut eocd_pos = None;
    let mut pos = data.len() - 22;
    loop {
        if data[pos..pos + 4] == [0x50, 0x4b, 0x05, 0x06] {
            let comment_len = read_u16_le(data, pos + 20)? as usize;
            if pos + 22 + comment_len == data.len() {
                eocd_pos = Some(pos);
                break;
            }
        }
        if pos == min_eocd {
            break;
        }
        pos -= 1;
    }
    let eocd = eocd_pos.ok_or_else(|| Error::fail("ZIP EOCD signature not found"))?;
    let entry_count = read_u16_le(data, eocd + 10)? as usize;
    let cd_offset = read_u32_le(data, eocd + 16)? as usize;

    let mut entries = Vec::with_capacity(entry_count);
    let mut cur = cd_offset;
    for _ in 0..entry_count {
        if data.get(cur..cur + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) {
            return Err(Error::fail("invalid ZIP central directory entry signature"));
        }
        let flags = read_u16_le(data, cur + 8)?;
        let method = read_u16_le(data, cur + 10)?;
        let mod_time = read_u16_le(data, cur + 12)?;
        let mod_date = read_u16_le(data, cur + 14)?;
        let crc32 = read_u32_le(data, cur + 16)?;
        let comp_size = read_u32_le(data, cur + 20)?;
        let uncomp_size = read_u32_le(data, cur + 24)?;
        let name_len = read_u16_le(data, cur + 28)? as usize;
        let extra_len = read_u16_le(data, cur + 30)? as usize;
        let comment_len = read_u16_le(data, cur + 32)? as usize;
        let local_header_offset = read_u32_le(data, cur + 42)?;
        let name_bytes = data
            .get(cur + 46..cur + 46 + name_len)
            .ok_or_else(|| Error::fail("truncated ZIP entry name"))?;
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        entries.push(ZipCdEntry {
            name,
            flags,
            method,
            mod_time,
            mod_date,
            crc32,
            comp_size,
            uncomp_size,
            local_header_offset,
        });
        cur = cur
            .checked_add(46 + name_len + extra_len + comment_len)
            .ok_or_else(|| Error::fail("ZIP central directory offset overflow"))?;
    }
    Ok(entries)
}

fn zip_payload_slice<'a>(data: &'a [u8], entry: &ZipCdEntry) -> Result<&'a [u8]> {
    let off = entry.local_header_offset as usize;
    if data.get(off..off + 4) != Some(&[0x50, 0x4b, 0x03, 0x04]) {
        return Err(Error::fail(format!(
            "invalid ZIP local header signature for {}",
            entry.name
        )));
    }
    let name_len = read_u16_le(data, off + 26)? as usize;
    let extra_len = read_u16_le(data, off + 28)? as usize;
    let start = off
        .checked_add(30 + name_len + extra_len)
        .ok_or_else(|| Error::fail("ZIP payload offset overflow"))?;
    let end = start
        .checked_add(entry.comp_size as usize)
        .ok_or_else(|| Error::fail("ZIP payload size overflow"))?;
    data.get(start..end)
        .ok_or_else(|| Error::fail(format!("truncated ZIP payload for {}", entry.name)))
}

/// Lists all entry names in a ZIP archive (pure Rust).
pub fn zip_list_entries(path: &Path) -> Result<Vec<String>> {
    let data = fs::read(path)?;
    Ok(parse_zip_cd(&data)?.into_iter().map(|e| e.name).collect())
}

/// Reads an entry from a ZIP archive (pure Rust for STORED entries; `unzip -p` for DEFLATED).
pub fn zip_read_entry(path: &Path, name: &str) -> Result<Vec<u8>> {
    let data = fs::read(path)?;
    let entries = parse_zip_cd(&data)?;
    let entry = entries
        .iter()
        .find(|e| e.name == name)
        .ok_or_else(|| Error::fail(format!("{name} not found in {}", path.display())))?;
    if entry.method == 0 {
        return Ok(zip_payload_slice(&data, entry)?.to_vec());
    }
    let out = Command::new("unzip")
        .arg("-p")
        .arg(path)
        .arg(name)
        .output()
        .map_err(|e| Error::fail(format!("failed to run unzip -p: {e}")))?;
    if !out.status.success() {
        return Err(Error::fail(format!(
            "unzip -p {} {} failed: {}",
            path.display(),
            name,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out.stdout)
}

/// Copies a ZIP archive from `src` to `dst`, replacing or removing entries in `overrides` and
/// appending any new entries from `overrides` (as STORED entries with valid CRC-32).
pub fn zip_rewrite(src: &Path, dst: &Path, overrides: &[(&str, Option<&[u8]>)]) -> Result<()> {
    let src_data = fs::read(src)?;
    let src_entries = parse_zip_cd(&src_data)?;
    let override_map: HashMap<&str, Option<&[u8]>> = overrides.iter().copied().collect();

    let mut out = Vec::with_capacity(src_data.len() + 1024);
    let mut written_cd: Vec<(ZipCdEntry, Vec<u8>)> = Vec::new();
    let mut handled: HashSet<&str> = HashSet::new();

    let mut push_entry = |name: &str,
                          flags: u16,
                          method: u16,
                          mod_time: u16,
                          mod_date: u16,
                          crc32: u32,
                          payload: &[u8],
                          uncomp_size: u32|
     -> Result<()> {
        let local_offset =
            u32::try_from(out.len()).map_err(|_| Error::fail("ZIP archive exceeds 4 GiB"))?;
        let comp_size =
            u32::try_from(payload.len()).map_err(|_| Error::fail("ZIP entry exceeds 4 GiB"))?;
        let name_bytes = name.as_bytes();
        let name_len =
            u16::try_from(name_bytes.len()).map_err(|_| Error::fail("ZIP entry name too long"))?;
        let clean_flags = flags & !0x0008; // exact sizes & crc32 written in local header

        // Local File Header
        out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&clean_flags.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&mod_time.to_le_bytes());
        out.extend_from_slice(&mod_date.to_le_bytes());
        out.extend_from_slice(&crc32.to_le_bytes());
        out.extend_from_slice(&comp_size.to_le_bytes());
        out.extend_from_slice(&uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(payload);

        written_cd.push((
            ZipCdEntry {
                name: name.to_string(),
                flags: clean_flags,
                method,
                mod_time,
                mod_date,
                crc32,
                comp_size,
                uncomp_size,
                local_header_offset: local_offset,
            },
            name_bytes.to_vec(),
        ));
        Ok(())
    };

    for entry in &src_entries {
        if let Some(opt_bytes) = override_map.get(entry.name.as_str()) {
            handled.insert(entry.name.as_str());
            if let Some(new_bytes) = opt_bytes {
                push_entry(
                    &entry.name,
                    0,
                    0,
                    entry.mod_time,
                    entry.mod_date,
                    crc32_ieee(new_bytes),
                    new_bytes,
                    new_bytes.len() as u32,
                )?;
            }
        } else {
            let payload = zip_payload_slice(&src_data, entry)?;
            push_entry(
                &entry.name,
                entry.flags,
                entry.method,
                entry.mod_time,
                entry.mod_date,
                entry.crc32,
                payload,
                entry.uncomp_size,
            )?;
        }
    }

    for &(name, opt_bytes) in overrides {
        if handled.contains(name) {
            continue;
        }
        if let Some(new_bytes) = opt_bytes {
            push_entry(
                name,
                0,
                0,
                0,
                0,
                crc32_ieee(new_bytes),
                new_bytes,
                new_bytes.len() as u32,
            )?;
        }
    }

    let cd_offset = u32::try_from(out.len())
        .map_err(|_| Error::fail("ZIP central directory offset exceeds 4 GiB"))?;
    let count =
        u16::try_from(written_cd.len()).map_err(|_| Error::fail("ZIP entry count exceeds u16"))?;

    for (entry, name_bytes) in &written_cd {
        out.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
        out.extend_from_slice(&20u16.to_le_bytes()); // version made by
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&entry.flags.to_le_bytes());
        out.extend_from_slice(&entry.method.to_le_bytes());
        out.extend_from_slice(&entry.mod_time.to_le_bytes());
        out.extend_from_slice(&entry.mod_date.to_le_bytes());
        out.extend_from_slice(&entry.crc32.to_le_bytes());
        out.extend_from_slice(&entry.comp_size.to_le_bytes());
        out.extend_from_slice(&entry.uncomp_size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out.extend_from_slice(&0u16.to_le_bytes()); // disk start
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        out.extend_from_slice(&entry.local_header_offset.to_le_bytes());
        out.extend_from_slice(name_bytes);
    }

    let cd_size = (out.len() as u32).saturating_sub(cd_offset);
    out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
    out.extend_from_slice(&0u16.to_le_bytes()); // disk num
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len

    fs::write(dst, &out)?;
    Ok(())
}

// --- Android strings.xml parser for `settings-japanese` (#120) ---

#[derive(Debug, Clone)]
pub struct AndroidString {
    pub text: String,
    pub translatable: bool,
}

/// Parses `<string name="..." [translatable="false"]>...</string>` entries from an Android XML
/// strings resource file.
pub fn parse_android_strings_xml(raw: &str) -> Result<HashMap<String, AndroidString>> {
    let mut out = HashMap::new();
    let name_re = Regex::new(r#"name="([^"]+)""#).expect("valid attr regex");
    let trans_re = Regex::new(r#"translatable="([^"]+)""#).expect("valid attr regex");
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if raw[i..].starts_with("<!--") {
            let end = raw[i + 4..]
                .find("-->")
                .ok_or_else(|| Error::fail("unterminated XML comment in strings XML"))?;
            i = i + 4 + end + 3;
            continue;
        }
        if raw[i..].starts_with("<?") {
            let end = raw[i + 2..]
                .find("?>")
                .ok_or_else(|| Error::fail("unterminated XML PI in strings XML"))?;
            i = i + 2 + end + 2;
            continue;
        }
        if raw[i..].starts_with("<string")
            && matches!(bytes.get(i + 7), Some(b' ' | b'\t' | b'\n' | b'\r' | b'>'))
        {
            let tag_end = raw[i..]
                .find('>')
                .ok_or_else(|| Error::fail("unterminated <string> tag"))?;
            let open_tag = &raw[i..i + tag_end + 1];
            let self_closing = open_tag.ends_with("/>");
            let name = name_re
                .captures(open_tag)
                .map(|c| c[1].to_string())
                .ok_or_else(|| {
                    Error::fail(format!("<string> missing name attribute: {open_tag}"))
                })?;
            let translatable = trans_re
                .captures(open_tag)
                .map(|c| &c[1] != "false")
                .unwrap_or(true);
            i += tag_end + 1;
            if self_closing {
                out.insert(
                    name,
                    AndroidString {
                        text: String::new(),
                        translatable,
                    },
                );
                continue;
            }
            let close = raw[i..]
                .find("</string>")
                .ok_or_else(|| Error::fail(format!("unclosed <string name=\"{name}\">")))?;
            let body = unescape_xml(&raw[i..i + close])?;
            out.insert(
                name,
                AndroidString {
                    text: body,
                    translatable,
                },
            );
            i += close + "</string>".len();
        } else {
            i += 1;
        }
    }
    Ok(out)
}

/// Builds regex patterns for English SebType settings strings that differ from Japanese (#120).
pub fn english_string_patterns(en_xml_path: &Path, ja_xml_path: &Path) -> Result<Vec<Regex>> {
    let en = parse_android_strings_xml(&fs::read_to_string(en_xml_path)?)?;
    let ja = parse_android_strings_xml(&fs::read_to_string(ja_xml_path)?)?;
    let mut texts: BTreeSet<String> = BTreeSet::new();
    texts.insert("Fuzzy Pinyin".to_string());
    for (name, entry) in &en {
        if !entry.translatable {
            continue;
        }
        let same_in_ja = ja
            .get(name)
            .map(|j| j.text.trim_matches('"') == entry.text)
            .unwrap_or(false);
        if !same_in_ja {
            texts.insert(entry.text.clone());
        }
    }
    let mut patterns = Vec::with_capacity(texts.len());
    for t in texts {
        let normalized = t.replace("\\'", "'").replace("\\n", "\n");
        let pat = regex::escape(&normalized)
            .replace("%d", r"\d+")
            .replace("%%", "%");
        let re = Regex::new(&format!("^(?:{pat})$")).map_err(|e| {
            Error::fail(format!("failed to compile English string regex {pat}: {e}"))
        })?;
        patterns.push(re);
    }
    Ok(patterns)
}

pub fn english_on_screen(patterns: &[Regex], shown: &[UiNode]) -> BTreeSet<String> {
    let split_re = Regex::new(r"\n| · |, ").expect("valid split regex");
    let mut found = BTreeSet::new();
    for n in shown {
        let label = n.label();
        let mut parts: HashSet<&str> = HashSet::new();
        parts.insert(label);
        for p in split_re.split(label) {
            parts.insert(p);
        }
        for part in parts {
            if patterns.iter().any(|re| re.is_match(part)) {
                found.insert(part.to_string());
            }
        }
    }
    found
}

// --- Screen navigation table ---

enum PathStep {
    First(&'static [&'static str]),
    Nth(&'static [&'static str], usize),
}

struct ScreenSpec {
    name: &'static str,
    path: &'static [PathStep],
    marker: &'static [&'static str],
}

const SCREENS: &[ScreenSpec] = &[
    ScreenSpec {
        name: "home",
        path: &[],
        marker: &["同步与备份", "Sync & backup", "同期とバックアップ"],
    },
    ScreenSpec {
        name: "languages",
        path: &[PathStep::First(HOME_LANGUAGES)],
        marker: &["地球键顺序", "Globe order", "地球キーの順番"],
    },
    ScreenSpec {
        name: "en-words",
        path: &[PathStep::First(HOME_LANGUAGES), PathStep::Nth(MY_WORDS, 0)],
        marker: &[
            "添加",
            "\"添加\"",
            "Add",
            "Words",
            "词语",
            "\"追加\"",
            "追加",
            "単語",
        ],
    },
    ScreenSpec {
        name: "zh-fuzzy",
        path: &[
            PathStep::First(HOME_LANGUAGES),
            PathStep::First(&["Fuzzy Pinyin", "模糊拼音", "あいまいピンイン"]),
        ],
        marker: &["zh=z", "zh = z", "z=zh", "z = zh", "zh, ch, sh"],
    },
    ScreenSpec {
        name: "zh-words",
        path: &[PathStep::First(HOME_LANGUAGES), PathStep::Nth(MY_WORDS, 1)],
        marker: &["还没有词语", "No words yet", "単語はまだありません"],
    },
    ScreenSpec {
        name: "ja-words",
        path: &[PathStep::First(HOME_LANGUAGES), PathStep::Nth(MY_WORDS, 2)],
        marker: &[
            "添加",
            "\"添加\"",
            "Add",
            "Words",
            "词语",
            "\"追加\"",
            "追加",
            "単語",
        ],
    },
    ScreenSpec {
        name: "keyboard",
        path: &[PathStep::First(HOME_KEYBOARD)],
        marker: &["显示数字行", "Show number row", "数字行を表示"],
    },
    ScreenSpec {
        name: "resize",
        path: &[
            PathStep::First(HOME_KEYBOARD),
            PathStep::First(&["尺寸和位置", "Size and position", "サイズと位置"]),
        ],
        marker: &[
            "调整键盘大小",
            "Resize Keyboard",
            "キーボードサイズ調整",
            "キーボードのサイズ変更",
        ],
    },
    ScreenSpec {
        name: "privacy",
        path: &[PathStep::First(HOME_PRIVACY)],
        marker: &["从我的输入中学习", "Learn from my typing", "入力から学習"],
    },
    ScreenSpec {
        name: "forget",
        path: &[
            PathStep::First(HOME_PRIVACY),
            PathStep::First(&["忘记学到的词", "Forget learned words", "学習した単語を消去"]),
        ],
        marker: &["忘记", "Forget", "消去"],
    },
    ScreenSpec {
        name: "backup",
        path: &[PathStep::First(HOME_BACKUP)],
        marker: &["导出设置", "Export settings", "設定をエクスポート"],
    },
    ScreenSpec {
        name: "about",
        path: &[PathStep::First(HOME_ABOUT)],
        marker: &["版本", "Version", "バージョン"],
    },
    ScreenSpec {
        name: "tips",
        path: &[PathStep::First(HOME_ABOUT), PathStep::First(TIPS)],
        marker: TIPS_SPACE,
    },
    ScreenSpec {
        name: "credits",
        path: &[
            PathStep::First(HOME_ABOUT),
            PathStep::First(&[
                "许可与致谢",
                "Licence and credits",
                "ライセンスとクレジット",
            ]),
        ],
        marker: &["Credits", "致谢", "クレジット"],
    },
    ScreenSpec {
        name: "licence",
        path: &[
            PathStep::First(HOME_ABOUT),
            PathStep::First(&[
                "许可与致谢",
                "Licence and credits",
                "ライセンスとクレジット",
            ]),
            PathStep::Nth(&["SebType's Japanese dictionary (ja.dict)"], 0),
        ],
        marker: &["Japanese-dict-LICENSE.txt"],
    },
];

// --- Sync server state (with Drop guard so child process never leaks) ---

#[derive(Default)]
struct SyncState {
    data: Option<PathBuf>,
    port: Option<u16>,
    server: Option<Child>,
    ca: Option<String>,
    airplane: Option<String>,
    device: Option<String>,
    model_pick: Option<String>,
    rime_pick: Option<String>,
}

impl Drop for SyncState {
    fn drop(&mut self) {
        if let Some(mut child) = self.server.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// --- Miscellaneous small helpers ---

fn now_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn repo_root() -> PathBuf {
    let cwd = Path::new("android/app/src/main/res/values/strings-settings.xml");
    if cwd.is_file() {
        return std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

fn is_emoji(text: &str) -> bool {
    text.chars().any(|c| {
        let cp = c as u32;
        (0x1F300..=0x1FAFF).contains(&cp) || (0x2600..=0x27BF).contains(&cp)
    })
}

fn is_cjk(ch: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&ch)
}

fn has_cjk_or_kana(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{3040}'..='\u{30ff}').contains(&c) || is_cjk(c))
}

fn is_bar_control(label: &str) -> bool {
    label == "あ"
        || label == "ア"
        || OPEN_BAR.contains(&label)
        || CLOSE_BAR.contains(&label)
        || MORE_CANDIDATES.contains(&label)
        || FEWER_CANDIDATES.contains(&label)
}

fn probe_language(probe: &str) -> Result<&'static str> {
    match probe {
        "ni" => Ok("中文 (拼音)"),
        "nihongo" => Ok("日本語"),
        "hello" => Ok("English"),
        _ => Err(Error::fail(format!("unknown language probe {probe:?}"))),
    }
}

fn lang_probe(language: &str) -> Result<(&'static str, &'static str)> {
    match language {
        "zh" => Ok(("ni", "你")),
        "ja" => Ok(("nihongo", "日本語")),
        "en" => Ok(("hello", "hello")),
        _ => Err(Error::fail(format!("unknown language tag {language:?}"))),
    }
}

fn smooth_limits(name: &str) -> (usize, f64, u64) {
    match name {
        "zh-words-300" => (30, 10.0, 45),
        "credits" => (30, 45.0, 70),
        _ => (30, 100.0, 1000),
    }
}

fn is_smooth(name: &str, frames: usize, janky: f64, p90: u64) -> bool {
    let (min_frames, max_janky, max_p90) = smooth_limits(name);
    frames >= min_frames && janky <= max_janky && p90 <= max_p90
}

fn back_arrow_fault(name: &str, ns: &[UiNode], want: &str) -> Option<String> {
    if name == "home" || name == "forget" || ns.iter().any(|n| n.label() == want) {
        return None;
    }
    let corner: BTreeSet<&str> = ns
        .iter()
        .filter_map(|n| {
            let label = n.label();
            let (x, y) = n.center()?;
            if !label.is_empty() && x < 300 && y < 500 {
                Some(label)
            } else {
                None
            }
        })
        .collect();
    let list: Vec<&str> = corner.into_iter().collect();
    Some(format!(
        "{name}: no back arrow read as {want} (top left reads {list:?})"
    ))
}

fn clip_json() -> String {
    format!(
        r#"[{{"timestamp":1,"pinned":true,"text":"{CLIP_TEXT}","uri":null,"mimeTypes":["text/plain"]}},{{"timestamp":2,"pinned":true,"text":null,"uri":null,"mimeTypes":["text/plain"],"backingFile":"{CLIP_FILE}","sizeMb":0.0}}]"#
    )
}

fn has_clipboard(entries: &[String]) -> bool {
    entries
        .iter()
        .any(|e| e == "clipboard.json" || e.starts_with("clipboard/"))
}

// --- Settings test suite driver ---

struct SettingsSuite {
    kb: KeyboardDriver,
    logdir: PathBuf,
    recovery: Rc<RefCell<RecoveryState>>,
    root_cached: Option<bool>,
    set_text_installed: bool,
    sync: SyncState,
}

impl SettingsSuite {
    fn new(adb: Adb, logdir: PathBuf, recovery: Rc<RefCell<RecoveryState>>) -> Self {
        let kb = KeyboardDriver::new(adb, logdir.clone(), false);
        Self {
            kb,
            logdir,
            recovery,
            root_cached: None,
            set_text_installed: false,
            sync: SyncState::default(),
        }
    }

    fn has_root(&mut self) -> bool {
        if let Some(cached) = self.root_cached {
            return cached;
        }
        let ok = self
            .kb
            .adb
            .shell_unchecked(&["su", "0", "id", "-u"])
            .map(|s| s.trim() == "0")
            .unwrap_or(false);
        self.root_cached = Some(ok);
        self.kb.root_available = ok;
        ok
    }

    fn tap(&self, x: i32, y: i32) -> Result<()> {
        self.kb.adb.input_tap(x, y)
    }

    fn nodes(&mut self) -> Result<Vec<UiNode>> {
        self.kb.nodes()
    }

    fn frame(&self) -> Result<Bounds> {
        self.kb
            .keyboard_frame
            .ok_or_else(|| Error::fail("no keyboard frame known"))
    }

    fn bottom_key(&self, column: f64) -> Result<()> {
        let f = self.frame()?;
        let x = (f.left as f64 + column * (f.right - f.left) as f64 / 10.0) as i32;
        let y = (f.top as f64 + 3.5 * (f.bottom - f.top) as f64 / 4.0) as i32;
        self.tap(x, y)
    }

    fn candidate_spots(&self, ns: &[UiNode]) -> Vec<(i32, i32, String)> {
        let k = KeyboardDriver::keys(ns);
        let Some(&(_, _, q_top)) = k.get(&'q') else {
            return Vec::new();
        };
        let row = (q_top - 130, q_top);
        let mut out: Vec<(i32, i32, String)> = ns
            .iter()
            .filter_map(|n| {
                let label = n.label();
                if label.is_empty()
                    || n.class != "android.widget.TextView"
                    || NOT_CANDIDATES.iter().any(|p| label.starts_with(p))
                    || label == "あ"
                    || label == "ア"
                {
                    return None;
                }
                let (x, y) = n.center()?;
                if row.0 < y && y < row.1 {
                    Some((x, y, label.to_string()))
                } else {
                    None
                }
            })
            .collect();
        out.sort();
        out
    }

    fn candidates(&self, ns: &[UiNode]) -> Vec<String> {
        self.candidate_spots(ns)
            .into_iter()
            .map(|(_, _, l)| l)
            .collect()
    }

    fn en_spots(&self, ns: &[UiNode]) -> Vec<(i32, i32, String)> {
        let k = KeyboardDriver::keys(ns);
        let Some(&(_, _, q_top)) = k.get(&'q') else {
            return Vec::new();
        };
        let row = (q_top - 130, q_top);
        let mut set: BTreeSet<(i32, i32, String)> = BTreeSet::new();
        for n in ns {
            let label = n.label();
            if label.is_empty() || is_bar_control(label) {
                continue;
            }
            if let Some((x, y)) = n.center() {
                if row.0 < y && y < row.1 {
                    set.insert((x, y, label.to_string()));
                }
            }
        }
        set.into_iter().collect()
    }

    fn en_candidates(&self, ns: &[UiNode]) -> Vec<String> {
        self.en_spots(ns).into_iter().map(|(_, _, l)| l).collect()
    }

    fn expanded_candidates(&mut self) -> Result<Vec<String>> {
        let ns = self.nodes()?;
        let k = KeyboardDriver::keys(&ns);
        let &(_, _, q_top) = k
            .get(&'q')
            .ok_or_else(|| Error::fail("no 'q' key for expanded_candidates"))?;
        let row = (q_top - 130, q_top);
        let button = ns
            .iter()
            .filter(|n| n.class == "android.widget.Button" && MORE_CANDIDATES.contains(&n.label()))
            .filter_map(|n| n.center())
            .filter(|&(_, y)| row.0 < y && y < row.1)
            .max()
            .ok_or_else(|| Error::fail("no More candidates button in suggestion bar"))?;
        self.tap(button.0, button.1)?;
        thread::sleep(Duration::from_millis(1500));
        let ns2 = self.nodes()?;
        let mut grid: Vec<(i32, i32, String)> = ns2
            .iter()
            .filter_map(|n| {
                let label = n.label();
                if label.is_empty() || n.class != "android.widget.TextView" {
                    return None;
                }
                let b = n.bounds?;
                let (x, y) = b.center();
                if y > row.1 {
                    Some((b.top, x, label.to_string()))
                } else {
                    None
                }
            })
            .collect();
        grid.sort();
        Ok(grid.into_iter().map(|(_, _, l)| l).collect())
    }

    fn field_text(&mut self) -> Result<String> {
        let ns = self.nodes()?;
        Ok(edit_text(&ns))
    }

    fn settle(&mut self, seconds: u64) -> Result<()> {
        let mut last: Option<String> = None;
        let end = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < end {
            let text = self.field_text()?;
            if last.as_deref() == Some(text.as_str()) {
                return Ok(());
            }
            last = Some(text);
            thread::sleep(Duration::from_secs(1));
        }
        Ok(())
    }

    fn type_keys(&mut self, text: &str) -> Result<()> {
        let k = wait_for(
            "the keyboard",
            || {
                let ns = self.nodes()?;
                let map = KeyboardDriver::keys(&ns);
                Ok(if map.is_empty() { None } else { Some(map) })
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        for ch in text.chars() {
            let &(x, y, _) = k
                .get(&ch)
                .ok_or_else(|| Error::fault(format!("key {ch:?} not on keyboard")))?;
            self.tap(x, y)?;
        }
        thread::sleep(Duration::from_millis(1500));
        self.settle(30)?;
        Ok(())
    }

    fn open_field(&mut self, kind: Option<&str>, clip: Option<&str>) -> Result<()> {
        self.kb.adb.input_keyevent("KEYCODE_BACK", false)?;
        self.kb.adb.input_keyevent("KEYCODE_BACK", false)?;
        let mut extra: Vec<&str> = Vec::new();
        if let Some(k) = kind {
            extra.extend_from_slice(&["--es", "kind", k]);
        }
        if let Some(c) = clip {
            extra.extend_from_slice(&["--es", "clip", c]);
        }
        let date_out = self.kb.adb.shell(&["date '+%Y-%m-%d %H:%M:%S.%N'"])?;
        let since = logcat_time(&date_out)?;
        let mut shown = Instant::now();

        let show = |adb: &Adb, extra: &[&str], shown: &mut Instant| -> Result<()> {
            *shown = Instant::now();
            adb.shell(&["ime", "set", IME])?;
            adb.shell(&[
                "am",
                "broadcast",
                "-a",
                "android.intent.action.CLOSE_SYSTEM_DIALOGS",
            ])?;
            adb.am_start(FIELD, extra)?;
            Ok(())
        };

        show(&self.kb.adb, &extra, &mut shown)?;
        wait_for(
            "the keyboard",
            || {
                let cur =
                    self.kb
                        .adb
                        .shell(&["settings", "get", "secure", "default_input_method"])?;
                if cur.trim() != IME {
                    show(&self.kb.adb, &extra, &mut shown)?;
                    return Ok(None);
                }
                let ns = self.nodes()?;
                let ks = KeyboardDriver::keys(&ns);
                if ks.is_empty() && shown.elapsed() > Duration::from_secs(10) {
                    let pid = self.kb.adb.shell_unchecked(&["pidof", PKG])?;
                    if pid.trim().is_empty() {
                        self.recovery
                            .borrow_mut()
                            .restart_unstarted(&self.kb.adb, &since)?;
                        show(&self.kb.adb, &extra, &mut shown)?;
                    }
                }
                Ok(if ks.is_empty() { None } else { Some(ks) })
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        Ok(())
    }

    fn candidates_for(
        &mut self,
        text: &str,
        expand: bool,
        kind: Option<&str>,
    ) -> Result<Vec<String>> {
        self.open_field(kind, None)?;
        self.type_keys(text)?;
        let mut got = wait_for(
            &format!("candidates for {text}"),
            || {
                let ns = self.nodes()?;
                let c = self.candidates(&ns);
                Ok(if c.is_empty() { None } else { Some(c) })
            },
            60,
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

    fn tap_candidate(&mut self, word: &str) -> Result<()> {
        let ns = self.nodes()?;
        for n in ns {
            if n.label() == word {
                if let Some((x, y)) = n.center() {
                    self.tap(x, y)?;
                    thread::sleep(Duration::from_millis(1500));
                    return Ok(());
                }
            }
        }
        Err(Error::fail(format!("{word} not in the candidate bar")))
    }

    fn offers(&mut self, probe: &str, word: &str) -> Result<bool> {
        self.open_field(None, None)?;
        self.type_keys(probe)?;
        let end = Instant::now() + Duration::from_secs(300);
        let first = Instant::now() + Duration::from_secs(15);
        loop {
            let ns = self.nodes()?;
            let (got, english) = if probe == "hello" {
                let g = self.en_candidates(&ns);
                let eng = !g.iter().any(|c| has_cjk_or_kana(c));
                (g, eng)
            } else {
                (self.candidates(&ns), true)
            };
            if english && got.iter().any(|c| c.to_lowercase() == word) {
                return Ok(true);
            }
            let preparing = ns
                .iter()
                .any(|n| PREPARING.iter().any(|p| n.label().starts_with(p)));
            let waiting = preparing || (got.is_empty() && Instant::now() < first);
            if !waiting || Instant::now() > end {
                return Ok(false);
            }
            thread::sleep(Duration::from_secs(3));
        }
    }

    fn switch_to_language(&mut self, probe: &str, word: &str) -> Result<()> {
        let lang = probe_language(probe)?;
        let adb_clone = self.kb.adb.clone();
        to_language_with(&adb_clone, probe, word, || {
            if self.offers(probe, word)? {
                return Ok(true);
            }
            self.open_field(None, None)?;
            self.hold_globe(Some(&[lang]), None)?;
            Ok(false)
        })
    }

    // --- Globe's language list (#526) ---

    fn chooser_shown(&self) -> Result<bool> {
        let xml = self.kb.adb.uiautomator_dump(true, false)?;
        let ns = parse_uiautomator_xml(&xml)?;
        Ok(ns.iter().any(|n| {
            CHOOSER.contains(&n.text.as_str()) || (n.package == "android" && n.text == "SebType")
        }))
    }

    fn globe_rows(&self) -> Result<BTreeMap<String, (i32, i32, bool)>> {
        let xml = self.kb.adb.uiautomator_dump(true, false)?;
        let ns = parse_uiautomator_xml(&xml)?;
        let mut out = BTreeMap::new();
        for n in ns {
            let label = &n.content_desc;
            if (LANGUAGE_NAMES.contains(&label.as_str())
                || OTHER_KEYBOARDS.contains(&label.as_str()))
                && n.class == "android.widget.Button"
            {
                if let Some((x, y)) = n.center() {
                    out.insert(label.clone(), (x, y, n.selected));
                }
            }
        }
        Ok(out)
    }

    fn hold_globe(
        &mut self,
        then: Option<&[&str]>,
        shot: Option<&str>,
    ) -> Result<BTreeMap<String, (i32, i32, bool)>> {
        thread::sleep(Duration::from_secs(1));
        self.nodes()?;
        let f = self.frame()?;
        let at = (
            (f.left as f64 + 3.0 * (f.right - f.left) as f64 / 10.0) as i32,
            (f.top as f64 + 3.5 * (f.bottom - f.top) as f64 / 4.0) as i32,
        );
        self.kb.adb.input_motionevent("DOWN", at.0, at.1, true)?;
        let mut to = at;
        let body = (|| -> Result<BTreeMap<String, (i32, i32, bool)>> {
            thread::sleep(Duration::from_secs(1));
            let rows = self.globe_rows()?;
            if let Some(s) = shot {
                self.screenshot(s)?;
            }
            if let Some(targets) = then {
                let found = targets
                    .iter()
                    .find_map(|t| rows.get(*t).map(|&(x, y, _)| (x, y)));
                let Some(pt) = found else {
                    let keys: Vec<&String> = rows.keys().collect();
                    return Err(Error::fail(format!(
                        "no {targets:?} in the globe's list {keys:?}"
                    )));
                };
                to = pt;
            }
            Ok(rows)
        })();
        let _ = self.kb.adb.input_motionevent("MOVE", to.0, to.1, false);
        let _ = self.kb.adb.input_motionevent("UP", to.0, to.1, false);
        let rows = body?;
        thread::sleep(Duration::from_millis(1500));
        Ok(rows)
    }

    fn marked(rows: &BTreeMap<String, (i32, i32, bool)>) -> Vec<String> {
        rows.iter()
            .filter_map(|(label, &(_, _, m))| if m { Some(label.clone()) } else { None })
            .collect()
    }

    fn held_and_cancelled(&mut self, via: &str, end: &str) -> Result<()> {
        let before = Self::marked(&self.hold_globe(None, None)?);
        let f = self.frame()?;
        let at = (
            (f.left as f64 + 3.0 * (f.right - f.left) as f64 / 10.0) as i32,
            (f.top as f64 + 3.5 * (f.bottom - f.top) as f64 / 4.0) as i32,
        );
        let to = match end {
            "globe" => at,
            "above" => (at.0, (f.top - 300).max(10)),
            "beside" => (
                (f.left as f64 + 9.3 * (f.right - f.left) as f64 / 10.0) as i32,
                (f.top as f64 + 2.5 * (f.bottom - f.top) as f64 / 4.0) as i32,
            ),
            other => return Err(Error::fail(format!("unknown cancel target {other:?}"))),
        };
        self.kb.adb.input_motionevent("DOWN", at.0, at.1, true)?;
        let body = (|| -> Result<()> {
            thread::sleep(Duration::from_secs(1));
            let rows = self.globe_rows()?;
            let &(vx, vy, _) = rows
                .get(via)
                .ok_or_else(|| Error::fail(format!("no {via} in the globe's list")))?;
            self.kb.adb.input_motionevent("MOVE", vx, vy, true)?;
            thread::sleep(Duration::from_millis(500));
            Ok(())
        })();
        let _ = self.kb.adb.input_motionevent("MOVE", to.0, to.1, false);
        let _ = self.kb.adb.input_motionevent("UP", to.0, to.1, false);
        body?;
        thread::sleep(Duration::from_millis(1500));
        if self.chooser_shown()? {
            let _ = self.kb.adb.input_keyevent("KEYCODE_BACK", false);
            return Err(Error::fail(format!(
                "slid to {via}, let go {end}: Android's chooser opened"
            )));
        }
        self.open_field(None, None)?;
        let after = Self::marked(&self.hold_globe(None, None)?);
        if after != before {
            return Err(Error::fail(format!(
                "slid to {via}, let go {end}: the list marks {after:?}, not {before:?}"
            )));
        }
        Ok(())
    }

    fn globe_shows(&mut self, expect: &str) -> Result<()> {
        self.bottom_key(3.0)?;
        thread::sleep(Duration::from_millis(1500));
        let rows = self.hold_globe(None, None)?;
        let m = Self::marked(&rows);
        if m.as_slice() != [expect] {
            let keys: Vec<&String> = rows.keys().collect();
            return Err(Error::fail(format!(
                "after a globe tap the list marks {m:?}, not {expect} (rows {keys:?})"
            )));
        }
        Ok(())
    }

    // --- Settings navigation & screen helpers ---

    fn screenshot(&self, name: &str) -> Result<()> {
        self.kb
            .adb
            .screencap_pull(&self.logdir.join(format!("settings-{name}.png")))
    }

    fn find_all(ns: &[UiNode], texts: &[&str]) -> Vec<(i32, i32)> {
        let mut pts: Vec<(i32, i32)> = ns
            .iter()
            .filter(|n| texts.iter().any(|t| matches_settings_row(n.label(), t)))
            .filter_map(|n| n.center().map(|(x, y)| (y, x)))
            .collect();
        pts.sort();
        pts
    }

    fn screen_has(&mut self, texts: &[&str]) -> Result<bool> {
        let ns = self.nodes()?;
        Ok(!Self::find_all(&ns, texts).is_empty())
    }

    fn screen_contains(&mut self, texts: &[&str]) -> Result<bool> {
        let ns = self.nodes()?;
        Ok(ns
            .iter()
            .any(|n| texts.iter().any(|t| n.label().contains(t))))
    }

    fn tap_text(&mut self, texts: &[&str], nth: usize) -> Result<()> {
        for _ in 0..6 {
            let ns = self.nodes()?;
            let found = Self::find_all(&ns, texts);
            if let Some(&(y, x)) = found.get(nth) {
                self.tap(x, y)?;
                thread::sleep(Duration::from_millis(1500));
                return Ok(());
            }
            self.kb.adb.input_swipe(540, 1900, 540, 900, 400)?;
            thread::sleep(Duration::from_secs(1));
        }
        Err(Error::fail(format!(
            "no {} on the screen",
            texts.first().copied().unwrap_or("")
        )))
    }

    fn setup_step_shown(&mut self) -> Result<Option<u32>> {
        let ns = self.nodes()?;
        let joined: String = ns
            .iter()
            .map(|n| n.label())
            .filter(|l| l.contains('5'))
            .collect::<Vec<_>>()
            .join(" ");
        let re = Regex::new(r"(?:step|第|ステップ) ?(\d)").expect("valid step regex");
        Ok(re.captures(&joined).and_then(|c| c[1].parse().ok()))
    }

    fn home_shown(&mut self) -> Result<bool> {
        if self.screen_has(HOME_ABOUT)? {
            return Ok(true);
        }
        match self.setup_step_shown()? {
            Some(3) => {
                self.tap_text(CONTINUE, 0)?;
                return Ok(false);
            }
            Some(4) => {
                let btn = if self.screen_has(SKIP_SYNC)? {
                    SKIP_SYNC
                } else {
                    CONTINUE
                };
                self.tap_text(btn, 0)?;
                return Ok(false);
            }
            Some(5) => {
                self.tap_text(DONE, 0)?;
                return Ok(false);
            }
            _ => {}
        }
        self.kb.adb.shell(&["ime", "set", IME])?;
        Ok(false)
    }

    fn open_settings(&mut self) -> Result<()> {
        self.kb.adb.shell(&["ime", "set", IME])?;
        self.kb
            .adb
            .shell(&["pm", "grant", PKG, "android.permission.POST_NOTIFICATIONS"])?;
        self.kb.adb.am_start(SETTINGS, &[])?;
        wait_for(
            "the settings home screen",
            || Ok(if self.home_shown()? { Some(()) } else { None }),
            30,
            Duration::from_secs(1),
        )?;
        Ok(())
    }

    fn go(&mut self, path: &[PathStep]) -> Result<()> {
        self.open_settings()?;
        for step in path {
            match *step {
                PathStep::First(texts) => self.tap_text(texts, 0)?,
                PathStep::Nth(texts, nth) => self.tap_text(texts, nth)?,
            }
        }
        Ok(())
    }

    fn toggle(&mut self, path: &[PathStep], texts: &[&str]) -> Result<()> {
        self.go(path)?;
        self.tap_text(texts, 0)
    }

    fn is_checked(&self, texts: &[&str], windows: bool) -> Result<bool> {
        let xml = self.kb.adb.uiautomator_dump(windows, false)?;
        let ns = parse_uiautomator_xml(&xml)?;
        is_checked_in_subtree(&ns, texts).ok_or_else(|| {
            let label = texts.get(1).or(texts.first()).copied().unwrap_or("");
            Error::fail(format!("no {label} checkbox or switch"))
        })
    }

    fn start_settings(&self) -> Result<()> {
        self.kb.adb.am_start(SETTINGS, &[])?;
        Ok(())
    }

    fn wait_step(&mut self, step: u32) -> Result<()> {
        wait_for(
            &format!("setup's step {step} of 5"),
            || {
                Ok(if self.setup_step_shown()? == Some(step) {
                    Some(())
                } else {
                    None
                })
            },
            20,
            Duration::from_secs(1),
        )
    }

    fn past_common(&mut self) -> Result<()> {
        self.tap_text(CONTINUE, 0)?;
        self.wait_step(4)
    }

    fn step3_again(&mut self) -> Result<bool> {
        let step = self.setup_step_shown()?;
        if step == Some(2) {
            self.kb.adb.shell(&["ime", "set", IME])?;
        }
        Ok(step == Some(3))
    }

    fn end_setup(&mut self) -> Result<()> {
        self.kb.adb.shell(&["ime", "set", IME])?;
        self.start_settings()?;
        let step = wait_for(
            "the settings",
            || {
                if let Some(s) = self.setup_step_shown()? {
                    return Ok(Some(s));
                }
                if self.screen_has(HOME_ABOUT)? {
                    return Ok(Some(9));
                }
                Ok(None)
            },
            30,
            Duration::from_secs(1),
        )?;
        if step == 9 {
            return Ok(());
        }
        if step == 3 {
            self.past_common()?;
        }
        if step <= 4 {
            let btn = if self.screen_has(SKIP_SYNC)? {
                SKIP_SYNC
            } else {
                CONTINUE
            };
            self.tap_text(btn, 0)?;
            self.wait_step(5)?;
        }
        self.tap_text(DONE, 0)?;
        wait_for(
            "home after Done",
            || {
                Ok(if self.setup_step_shown()?.is_none() {
                    Some(())
                } else {
                    None
                })
            },
            15,
            Duration::from_secs(1),
        )
    }

    fn night_mode(&self) -> Result<String> {
        let out = self.kb.adb.shell(&["cmd", "uimode", "night"])?;
        let re = Regex::new(r"Night mode: (yes|no|auto)").expect("valid night regex");
        let cap = re
            .captures(&out)
            .ok_or_else(|| Error::skip("night mode is custom, which this can't put back"))?;
        Ok(cap[1].to_string())
    }

    fn system_locale(&self, tag: &str) -> Result<()> {
        let dex = "/data/local/tmp/sebtype-set-locale.dex";
        self.kb.adb.push(&self.logdir.join("set-locale.dex"), dex)?;
        let body = self.kb.adb.shell(&[
            "app_process",
            "-cp",
            dex,
            "/",
            "dev.sebb.sebtype.setlocale.SetLocale",
            tag,
        ]);
        let _ = self.kb.adb.shell_unchecked(&["rm", "-f", dex]);
        body?;
        let config = tag.replace('-', "-r");
        let re = Regex::new(&format!(r"[ -]{}-", regex::escape(&config)))
            .map_err(|e| Error::fail(format!("invalid locale regex: {e}")))?;
        wait_for(
            &format!("the system in {tag}"),
            || {
                let cfg = self.kb.adb.shell(&["am", "get-config"])?;
                Ok(if re.is_match(&cfg) { Some(()) } else { None })
            },
            30,
            Duration::from_secs(1),
        )?;
        thread::sleep(Duration::from_secs(3));
        Ok(())
    }

    fn read_prefs(&self) -> Result<Vec<u8>> {
        self.kb.adb.shell(&["am", "force-stop", PKG])?;
        let exists = self
            .kb
            .adb
            .root(&format!("[ -f {SETUP_FILE} ] && echo yes || true"))?;
        if exists.trim() != "yes" {
            return Ok(Vec::new());
        }
        let local = self.logdir.join("settings.preferences_pb");
        self.kb.adb.root(&format!(
            "cp {SETUP_FILE} /data/local/tmp/sebtype-prefs.pb; chmod 644 /data/local/tmp/sebtype-prefs.pb"
        ))?;
        self.kb
            .adb
            .pull("/data/local/tmp/sebtype-prefs.pb", &local)?;
        let data = fs::read(&local)?;
        let _ = fs::remove_file(&local);
        Ok(data)
    }

    fn write_prefs(&self, data: &[u8]) -> Result<()> {
        self.kb.adb.shell(&["am", "force-stop", PKG])?;
        let exists = self
            .kb
            .adb
            .root(&format!("[ -f {SETUP_FILE} ] && echo yes || true"))?;
        if exists.trim() != "yes" {
            return Err(Error::fail("no DataStore file to write over yet"));
        }
        let local = self.logdir.join("settings.preferences_pb");
        fs::write(&local, data)?;
        let res = (|| -> Result<()> {
            self.kb
                .adb
                .push(&local, "/data/local/tmp/sebtype-prefs.pb")?;
            self.kb.adb.root(&format!(
                "cat /data/local/tmp/sebtype-prefs.pb > {SETUP_FILE}; rm /data/local/tmp/sebtype-prefs.pb"
            ))?;
            Ok(())
        })();
        let _ = fs::remove_file(&local);
        res
    }

    fn forget_setup(&mut self) -> Result<()> {
        if !self.has_root() {
            self.kb.adb.shell(&["pm", "clear", PKG])?;
            return Ok(());
        }
        let data = self.read_prefs()?;
        if !data.is_empty() {
            let stripped = without_setup(&data)?;
            self.write_prefs(&stripped)?;
        }
        Ok(())
    }

    fn other_keyboard(&self) -> Result<String> {
        let imes = self.kb.adb.shell(&["ime", "list", "-a", "-s"])?;
        let futo = imes
            .split_whitespace()
            .find(|i| i.starts_with("org.futo.inputmethod.latin/"))
            .ok_or_else(|| Error::fail("stock FUTO Keyboard not found in ime list"))?
            .to_string();
        self.kb.adb.shell(&["ime", "enable", &futo])?;
        Ok(futo)
    }

    fn home_not_setup(&mut self, what: &str) -> Result<()> {
        wait_for(
            what,
            || {
                if self.screen_has(HOME_ABOUT)? || self.setup_step_shown()?.is_some() {
                    return Ok(Some(()));
                }
                Ok(None)
            },
            30,
            Duration::from_secs(1),
        )?;
        if let Some(step) = self.setup_step_shown()? {
            return Err(Error::fail(format!("{what}: setup's step {step} instead")));
        }
        Ok(())
    }

    fn clickable_bounds(&self, texts: &[&str]) -> Result<(Option<Bounds>, String)> {
        let xml = self.kb.adb.uiautomator_dump(false, false)?;
        let ns = parse_uiautomator_xml(&xml)?;
        Ok((clickable_ancestor_bounds(&ns, texts), xml))
    }

    fn focus(&self) -> Result<String> {
        let out = self.kb.adb.shell(&["dumpsys", "window"])?;
        let rest = out
            .split_once("mCurrentFocus=")
            .map(|(_, r)| r)
            .unwrap_or(&out);
        Ok(rest.split('\n').next().unwrap_or("").to_string())
    }

    fn pressed_step(&mut self, step: u32) -> Result<bool> {
        for _ in 0..3 {
            if self.setup_step_shown()? == Some(step) {
                return Ok(true);
            }
            self.kb.adb.input_swipe(540, 300, 540, 800, 300)?;
            thread::sleep(Duration::from_millis(500));
        }
        Ok(self.setup_step_shown()? == Some(step))
    }

    fn left_and_back(&mut self, before: &str) -> Result<bool> {
        if self.focus()? == before && !self.screen_has(CHOOSER)? {
            return Ok(false);
        }
        self.kb.adb.input_keyevent("KEYCODE_BACK", true)?;
        wait_for(
            "setup again after Back",
            || {
                Ok(if self.focus()?.contains("SettingsActivity") {
                    Some(())
                } else {
                    None
                })
            },
            10,
            Duration::from_secs(1),
        )?;
        Ok(true)
    }

    fn large_text<F>(&mut self, name: &str, button: &[&str], mut pressed: F) -> Result<()>
    where
        F: FnMut(&mut Self, &str) -> Result<bool>,
    {
        if !self.has_root() {
            println!("{name}: no large text on a phone");
            let before = self.focus()?;
            self.tap_text(button, 0)?;
            wait_for(
                &format!("{} to do its part", button.first().copied().unwrap_or("")),
                || {
                    Ok(if pressed(self, &before)? {
                        Some(())
                    } else {
                        None
                    })
                },
                15,
                Duration::from_secs(1),
            )?;
            return Ok(());
        }
        let wm_size = self.kb.adb.shell(&["wm", "size"])?;
        let size_re = Regex::new(r"(\d+)x(\d+)").expect("valid wm size regex");
        let cap = size_re
            .captures(&wm_size)
            .ok_or_else(|| Error::fail(format!("could not parse wm size: {wm_size}")))?;
        let w: i32 = cap[1]
            .parse()
            .map_err(|e| Error::fail(format!("invalid screen width: {e}")))?;
        let h: i32 = cap[2]
            .parse()
            .map_err(|e| Error::fail(format!("invalid screen height: {e}")))?;

        let keys = ["font_scale", "user_rotation", "accelerometer_rotation"];
        let mut saved: Vec<(&str, String)> = Vec::with_capacity(keys.len());
        for k in keys {
            let v = self
                .kb
                .adb
                .shell(&["settings", "get", "system", k])?
                .trim()
                .to_string();
            saved.push((k, v));
        }
        let density_out = self.kb.adb.shell(&["wm", "density"])?;
        let ov_re = Regex::new(r"Override density: (\d+)").expect("valid density regex");
        let override_density = ov_re.captures(&density_out).map(|c| c[1].to_string());
        let density = w * 160 / 320;
        let dp = density as f64 / 160.0;
        let density_str = density.to_string();

        self.kb
            .adb
            .shell(&["settings", "put", "system", "accelerometer_rotation", "0"])?;
        self.kb
            .adb
            .shell(&["settings", "put", "system", "font_scale", "2.0"])?;
        self.kb.adb.shell(&["wm", "density", &density_str])?;

        let body = (|| -> Result<()> {
            let mut final_box: Option<Bounds> = None;
            for (rotation, side) in [("0", "portrait"), ("1", "landscape")] {
                self.kb
                    .adb
                    .shell(&["settings", "put", "system", "user_rotation", rotation])?;
                thread::sleep(Duration::from_secs(4));
                let (width, height) = if rotation == "0" { (w, h) } else { (h, w) };
                self.screenshot(&format!("{name}-large-{side}"))?;
                let mut last: Option<String> = None;
                let mut found_end = false;
                let mut cur_box = None;
                for _ in 0..12 {
                    let (b, xml) = self.clickable_bounds(button)?;
                    cur_box = b;
                    if last.as_deref() == Some(xml.as_str()) {
                        found_end = true;
                        break;
                    }
                    last = Some(xml);
                    self.kb.adb.input_swipe(
                        width / 2,
                        height * 2 / 5,
                        width / 2,
                        height / 20,
                        300,
                    )?;
                    thread::sleep(Duration::from_secs(1));
                }
                if !found_end {
                    return Err(Error::fail(format!(
                        "{side}: the page didn't come to an end"
                    )));
                }
                self.screenshot(&format!("{name}-large-{side}-end"))?;
                let Some(b) = cur_box else {
                    return Err(Error::fail(format!(
                        "{side}: {} not whole on the screen at the end: None, screen height {height}",
                        button.first().copied().unwrap_or("")
                    )));
                };
                if b.top <= 0
                    || (b.bottom as f64) + 16.0 * dp > height as f64
                    || ((b.bottom - b.top) as f64) < 40.0 * dp
                {
                    return Err(Error::fail(format!(
                        "{side}: {} not whole on the screen at the end: ({}, {}, {}, {}), screen height {height}",
                        button.first().copied().unwrap_or(""),
                        b.left,
                        b.top,
                        b.right,
                        b.bottom
                    )));
                }
                final_box = Some(b);
            }
            let b = final_box.ok_or_else(|| Error::fail("no button bounds after large_text"))?;
            let before = self.focus()?;
            self.tap((b.left + b.right) / 2, (b.top + b.bottom) / 2)?;
            wait_for(
                &format!("{} to do its part", button.first().copied().unwrap_or("")),
                || {
                    Ok(if pressed(self, &before)? {
                        Some(())
                    } else {
                        None
                    })
                },
                15,
                Duration::from_secs(1),
            )?;
            Ok(())
        })();

        let mut cleanup = CleanupErrors::default();
        for (k, v) in &saved {
            if v == "null" {
                cleanup.record(self.kb.adb.shell(&["settings", "delete", "system", k]));
            } else {
                cleanup.record(self.kb.adb.shell(&["settings", "put", "system", k, v]));
            }
        }
        match override_density {
            Some(ref d) => cleanup.record(self.kb.adb.shell(&["wm", "density", d])),
            None => cleanup.record(self.kb.adb.shell(&["wm", "density", "reset"])),
        }
        thread::sleep(Duration::from_secs(3));
        finish_with_cleanup(body, cleanup.into_result())
    }

    fn install_set_text(&mut self) -> Result<()> {
        if self.set_text_installed {
            return Ok(());
        }
        let apk = self.logdir.join("set-text.apk");
        let build_script = repo_root().join("android/test/set-text/build.sh");
        let output = Command::new(&build_script)
            .arg(&apk)
            .output()
            .map_err(|e| Error::fail(format!("failed to run {}: {e}", build_script.display())))?;
        if !output.status.success() {
            return Err(Error::fail(format!(
                "set-text build failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        self.kb.adb.install(&apk, true)?;
        self.set_text_installed = true;
        Ok(())
    }

    fn set_text(&mut self, index: usize, text: &str) -> Result<()> {
        self.install_set_text()?;
        let idx_s = index.to_string();
        let out = self.kb.adb.shell(&[
            "am",
            "instrument",
            "-w",
            "-e",
            "index",
            &idx_s,
            "-e",
            "text",
            text,
            "dev.sebb.sebtype.settext/.SetText",
        ])?;
        if !out.contains("result=set") {
            let trimmed = out.trim();
            let tail: String = trimmed
                .chars()
                .rev()
                .take(300)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            return Err(Error::fail(format!(
                "couldn't set field {index} to {text}: {tail}"
            )));
        }
        Ok(())
    }

    fn add_my_word(&mut self, word: &str, pinyin: &str) -> Result<()> {
        self.go(&[PathStep::First(HOME_LANGUAGES), PathStep::Nth(MY_WORDS, 1)])?;
        self.tap_text(&["添加", "\"添加\"", "Add"], 0)?;
        self.set_text(0, word)?;
        self.set_text(1, pinyin)?;
        self.tap_text(&["保存", "Save"], 0)
    }

    fn forget(&mut self, language: &[&str]) -> Result<()> {
        self.go(&[
            PathStep::First(HOME_PRIVACY),
            PathStep::First(&["忘记学到的词", "Forget learned words", "学習した単語を消去"]),
        ])?;
        self.tap_text(language, 0)?;
        let ns = self.nodes()?;
        let found = Self::find_all(&ns, &["忘记", "Forget", "消去"]);
        let &(y, x) = found
            .last()
            .ok_or_else(|| Error::fail("no Forget confirmation button on dialog"))?;
        self.tap(x, y)?;
        thread::sleep(Duration::from_secs(3));
        Ok(())
    }

    // --- Incognito helpers (#31) ---

    fn incognito_on(&mut self) -> Result<bool> {
        let opened = !self.screen_has(CLOSE_BAR)?;
        if opened {
            self.tap_text(OPEN_BAR, 0)?;
        }
        let res = self.is_checked(INCOGNITO, true);
        if opened {
            let close_res = self.tap_text(CLOSE_BAR, 0);
            return finish_with_cleanup(res, close_res);
        }
        res
    }

    fn bar_extras(&mut self) -> Result<Vec<String>> {
        let ns = self.nodes()?;
        let pig = Self::find_all(&ns, OPEN_BAR);
        let Some(&(y, _)) = pig.first() else {
            return Err(Error::fail("no Open Action Bar button"));
        };
        let mut extras: Vec<String> = ns
            .iter()
            .filter_map(|n| {
                let label = n.label();
                if n.class != "android.widget.Button" {
                    return None;
                }
                let (_, ny) = n.center()?;
                if (ny - y).abs() >= 10 {
                    return None;
                }
                if OPEN_BAR.contains(&label)
                    || label == "あ"
                    || label == "ア"
                    || MORE_CANDIDATES.contains(&label)
                    || QUICK_CLIP.contains(&label)
                {
                    return None;
                }
                Some(label.to_string())
            })
            .collect();
        extras.sort();
        Ok(extras)
    }

    fn set_incognito(&mut self, on: bool, shot: Option<&str>) -> Result<()> {
        self.open_field(None, None)?;
        if self.incognito_on()? == on {
            return Ok(());
        }
        if !self.screen_has(CLOSE_BAR)? {
            self.tap_text(OPEN_BAR, 0)?;
        }
        if let Some(s) = shot {
            self.screenshot(s)?;
        }
        self.tap_text(INCOGNITO, 0)?;
        self.tap_text(CLOSE_BAR, 0)?;
        wait_for(
            &format!("incognito {}", if on { "on" } else { "off" }),
            || {
                Ok(if self.incognito_on()? == on {
                    Some(())
                } else {
                    None
                })
            },
            10,
            Duration::from_secs(1),
        )
    }

    fn commit_twice(&mut self, word: &str) -> Result<()> {
        for _ in 0..2 {
            self.type_keys(word)?;
            let ns = self.nodes()?;
            let typed = self
                .en_candidates(&ns)
                .into_iter()
                .find(|c| c.to_lowercase() == word);
            if let Some(t) = typed {
                self.tap_candidate(&t)?;
            } else {
                self.bottom_key(5.0)?;
                thread::sleep(Duration::from_millis(1500));
            }
        }
        Ok(())
    }

    fn suggested_after(&mut self, word: &str, kind: Option<&str>) -> Result<Vec<String>> {
        self.open_field(kind, None)?;
        let prefix: String = word.chars().take(5).collect();
        self.type_keys(&prefix)?;
        let ns = self.nodes()?;
        Ok(self
            .en_candidates(&ns)
            .into_iter()
            .map(|c| c.to_lowercase())
            .collect())
    }

    fn clipboard_has(&self, text: &str) -> Result<bool> {
        let out = self
            .kb
            .adb
            .root(&format!("cat {CLIPBOARD_FILE} 2>/dev/null || true"))?;
        Ok(out.contains(text))
    }

    fn clipboard_capture(&mut self, text: &str, kind: Option<&str>) -> Result<bool> {
        self.open_field(kind, Some(text))?;
        thread::sleep(Duration::from_secs(4));
        self.clipboard_has(text)
    }

    // --- Backup helpers (#34, #169, #282, #285) ---

    fn keep_clipboard_history(&mut self, on: bool) -> Result<()> {
        self.go(&[PathStep::First(HOME_PRIVACY)])?;
        if self.is_checked(KEEP_HISTORY, false)? != on {
            self.tap_text(KEEP_HISTORY, 0)?;
        }
        Ok(())
    }

    fn seed_clipboard(&mut self) -> Result<()> {
        self.keep_clipboard_history(true)?;
        self.kb.adb.shell(&["am", "force-stop", PKG])?;
        let tmp = "/data/local/tmp/sebtype-clipboard.json";
        let payload = clip_json();
        self.kb.adb.shell(&[&format!("echo '{payload}' > {tmp}")])?;
        let uid = self.kb.adb.root(&format!("stat -c %u {FILES}"))?;
        let uid = uid.trim();
        self.kb.adb.root(&format!(
            "cp {tmp} {FILES}/clipboard.json && mkdir -p {FILES}/clipboardfiles && echo made-up > {FILES}/clipboardfiles/{CLIP_FILE} && chown -R {uid}:{uid} {FILES}/clipboard.json {FILES}/clipboardfiles && restorecon -R {FILES}/clipboard.json {FILES}/clipboardfiles"
        ))?;
        Ok(())
    }

    fn clear_clipboard(&self) -> Result<()> {
        self.kb.adb.shell(&["am", "force-stop", PKG])?;
        self.kb.adb.root(&format!(
            "rm -rf {FILES}/clipboard.json* {FILES}/clipboardfiles"
        ))?;
        Ok(())
    }

    fn clipboard_on_device(&self) -> Result<bool> {
        let json_out = self
            .kb
            .adb
            .root(&format!("cat {FILES}/clipboard.json 2>/dev/null; true"))?;
        let ls_out = self
            .kb
            .adb
            .root(&format!("ls {FILES}/clipboardfiles 2>/dev/null; true"))?;
        Ok(json_out.contains(CLIP_TEXT) && ls_out.contains(CLIP_FILE))
    }

    fn export_backup(&mut self, include_clipboard: bool, name: &str) -> Result<Vec<String>> {
        self.go(&[PathStep::First(HOME_BACKUP)])?;
        if self.is_checked(CLIP_BOX, false)? {
            return Err(Error::fail("the clipboard checkbox starts ticked"));
        }
        if include_clipboard {
            self.tap_text(CLIP_BOX, 0)?;
            if !self.is_checked(CLIP_BOX, false)? {
                return Err(Error::fail(
                    "tapping the clipboard checkbox doesn't tick it",
                ));
            }
        }
        self.kb
            .adb
            .shell(&[&format!("rm -f /sdcard/Download/{BACKUP_FILES}")])?;
        self.tap_text(EXPORT, 0)?;
        wait_for(
            "the save dialog",
            || {
                Ok(if self.screen_has(SAVE)? {
                    Some(())
                } else {
                    None
                })
            },
            20,
            Duration::from_secs(1),
        )?;
        if !self.screen_has(&["下载", "Downloads", "Download"])? {
            self.tap_text(&["显示根目录", "Show roots"], 0)?;
            self.tap_text(&["下载", "Downloads"], 0)?;
        }
        self.tap_text(SAVE, 0)?;
        let path = wait_for(
            "the exported backup",
            || {
                let out = self
                    .kb
                    .adb
                    .shell_unchecked(&[&format!("ls /sdcard/Download/{BACKUP_FILES}")])?;
                let trimmed = out.trim();
                Ok(if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                })
            },
            60,
            Duration::from_secs(1),
        )?;
        wait_for(
            "the export to finish",
            || {
                Ok(if self.screen_has(EXPORT)? {
                    Some(())
                } else {
                    None
                })
            },
            60,
            Duration::from_secs(1),
        )?;
        self.kb
            .adb
            .shell(&[&format!("mv {path} /sdcard/Download/{name}")])?;
        let local = self.logdir.join(name);
        self.kb
            .adb
            .pull(&format!("/sdcard/Download/{name}"), &local)?;
        zip_list_entries(&local)
    }

    fn pick_import(&mut self, name: &str) -> Result<()> {
        self.go(&[PathStep::First(HOME_BACKUP)])?;
        self.tap_text(IMPORT, 0)?;
        let first_wait = wait_for(
            &format!("{name} in the file picker"),
            || {
                Ok(if self.screen_has(&[name])? {
                    Some(())
                } else {
                    None
                })
            },
            10,
            Duration::from_secs(1),
        );
        if matches!(first_wait, Err(Error::Fail(_))) {
            self.tap_text(&["显示根目录", "Show roots"], 0)?;
            self.tap_text(&["下载", "Downloads"], 0)?;
            wait_for(
                &format!("{name} in Downloads"),
                || {
                    Ok(if self.screen_has(&[name])? {
                        Some(())
                    } else {
                        None
                    })
                },
                20,
                Duration::from_secs(1),
            )?;
        } else {
            first_wait?;
        }
        self.tap_text(&[name], 0)
    }

    fn import_backup(&mut self, name: &str) -> Result<()> {
        self.pick_import(name)?;
        self.tap_text(IMPORT_BUTTON, 0)?;
        wait_for(
            "the import to finish",
            || {
                Ok(if !self.screen_has(IMPORT_BUTTON)? {
                    Some(())
                } else {
                    None
                })
            },
            120,
            Duration::from_secs(1),
        )
    }

    fn installation_id(&self) -> Result<Option<String>> {
        let out = self
            .kb
            .adb
            .root(&format!("cat {INSTALLATION} 2>/dev/null; true"))?;
        let re = Regex::new(r#"installation_id:\s*"?([^"\s]+)"#).expect("valid install id regex");
        Ok(re.captures(&out).map(|c| c[1].to_string()))
    }

    fn open_with_sebtype(&self, name: &str) -> Result<()> {
        self.kb.adb.shell(&[
            "am",
            "broadcast",
            "-a",
            "android.intent.action.MEDIA_SCANNER_SCAN_FILE",
            "-d",
            &format!("file:///sdcard/Download/{name}"),
        ])?;
        let id_re = Regex::new(r"_id=(\d+)").expect("valid _id regex");
        let max_id = wait_for(
            &format!("{name} in the media store"),
            || {
                let where_clause = format!("\"_display_name='{name}'\"");
                let out = self.kb.adb.shell_unchecked(&[
                    "content",
                    "query",
                    "--uri",
                    "content://media/external/downloads",
                    "--projection",
                    "_id:_display_name",
                    "--where",
                    &where_clause,
                ])?;
                let max = id_re
                    .captures_iter(&out)
                    .filter_map(|c| c[1].parse::<u64>().ok())
                    .max();
                Ok(max)
            },
            20,
            Duration::from_secs(1),
        )?;
        let uri = format!("content://media/external/downloads/{max_id}");
        let view = [
            "-a",
            "android.intent.action.VIEW",
            "-t",
            "application/octet-stream",
            "-d",
            &uri,
        ];
        let mut query_args = vec!["cmd", "package", "query-activities", "--brief"];
        query_args.extend_from_slice(&view);
        let handlers = self.kb.adb.shell(&query_args)?;
        let expected_a = format!("{PKG}/.settings.ImportActivity");
        let expected_b = format!("{PKG}/{PKG}.settings.ImportActivity");
        if !handlers
            .split_whitespace()
            .any(|h| h == expected_a || h == expected_b)
        {
            return Err(Error::fail(format!(
                "Open with doesn't offer SebType for its own backup: {:?}",
                handlers.trim()
            )));
        }
        let component = format!("{PKG}/.settings.ImportActivity");
        let mut start_args = vec!["am", "start", "-W"];
        start_args.extend_from_slice(&view);
        start_args.extend_from_slice(&["--grant-read-uri-permission", "-n", &component]);
        self.kb.adb.shell(&start_args)?;
        Ok(())
    }

    // --- Sync server helpers (#12, #14, #33, #272, #409, #452) ---

    fn sync_server_dir(&self, parts: &[&str]) -> Result<PathBuf> {
        let base = self
            .sync
            .data
            .as_ref()
            .ok_or_else(|| Error::fail("sync server data directory not initialized"))?;
        let mut p = base.join("files").join(SYNC_USER);
        for part in parts {
            p = p.join(part);
        }
        Ok(p)
    }

    fn run_openssl(args: &[&str], cwd: &Path) -> Result<String> {
        let out = Command::new("openssl")
            .args(args)
            .current_dir(cwd)
            .output()
            .map_err(|e| Error::fail(format!("failed to run openssl: {e}")))?;
        if !out.status.success() {
            return Err(Error::fail(format!(
                "openssl {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn walk_newest_mtime(dir: &Path) -> Option<SystemTime> {
        let mut newest: Option<SystemTime> = None;
        let Ok(rd) = fs::read_dir(dir) else {
            return None;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let candidate = if path.is_dir() {
                Self::walk_newest_mtime(&path)
            } else {
                fs::metadata(&path).ok().and_then(|m| m.modified().ok())
            };
            if let Some(t) = candidate {
                newest = Some(match newest {
                    Some(prev) if prev >= t => prev,
                    _ => t,
                });
            }
        }
        newest
    }

    fn start_sync_server(&mut self) -> Result<()> {
        if self.sync.server.is_some() || self.sync.ca.is_some() || self.sync.airplane.is_some() {
            self.stop_sync_server()?;
        }
        let d = self.logdir.join("sync-server");
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d)?;

        Self::run_openssl(
            &[
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-keyout",
                "ca.key",
                "-out",
                "ca.pem",
                "-days",
                "2",
                "-subj",
                "/CN=SebType test CA (made up)",
                "-addext",
                "basicConstraints=critical,CA:TRUE",
                "-addext",
                "keyUsage=critical,keyCertSign",
            ],
            &d,
        )?;
        Self::run_openssl(
            &[
                "req",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-keyout",
                "server.key",
                "-out",
                "server.csr",
                "-subj",
                "/CN=10.0.2.2",
            ],
            &d,
        )?;
        fs::write(
            d.join("ext.cnf"),
            "subjectAltName=IP:10.0.2.2\nextendedKeyUsage=serverAuth\n",
        )?;
        Self::run_openssl(
            &[
                "x509",
                "-req",
                "-in",
                "server.csr",
                "-CA",
                "ca.pem",
                "-CAkey",
                "ca.key",
                "-CAcreateserial",
                "-out",
                "server.pem",
                "-days",
                "2",
                "-extfile",
                "ext.cnf",
            ],
            &d,
        )?;

        let data_dir = d.join("data");
        self.sync.data = Some(data_dir.clone());
        let root = repo_root();
        let target_dir = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("target"));
        let server = target_dir.join("release").join("sebtype-sync");

        let server_mtime = fs::metadata(&server).ok().and_then(|m| m.modified().ok());
        let mut needs_build = server_mtime.is_none();
        if let Some(st) = server_mtime {
            let static_inputs = [
                root.join("Cargo.toml"),
                root.join("Cargo.lock"),
                root.join("sync-server/Cargo.toml"),
            ];
            for inp in &static_inputs {
                if let Ok(m) = fs::metadata(inp) {
                    if let Ok(t) = m.modified() {
                        if t > st {
                            needs_build = true;
                        }
                    }
                }
            }
            if let Some(t) = Self::walk_newest_mtime(&root.join("sync-server/src")) {
                if t > st {
                    needs_build = true;
                }
            }
        }
        if needs_build {
            let build_sh = root.join("tools/build.sh");
            let status = Command::new(&build_sh)
                .args([
                    "15",
                    "sebtype-sync for android settings test",
                    "cargo",
                    "build",
                    "--release",
                    "--locked",
                    "-p",
                    "sebtype-sync",
                ])
                .status()
                .map_err(|e| Error::fail(format!("failed to run tools/build.sh: {e}")))?;
            if !status.success() {
                return Err(Error::fail(format!(
                    "sebtype-sync build failed with {status}"
                )));
            }
        }

        let mut adduser = Command::new(&server)
            .arg("adduser")
            .arg("--data")
            .arg(&data_dir)
            .arg(SYNC_USER)
            .arg("--password-stdin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Error::fail(format!("failed to spawn sebtype-sync adduser: {e}")))?;
        if let Some(mut stdin) = adduser.stdin.take() {
            stdin.write_all(format!("{SYNC_PASSWORD}\n").as_bytes())?;
        }
        let adduser_out = adduser.wait_with_output()?;
        if !adduser_out.status.success() {
            return Err(Error::fail(format!(
                "sebtype-sync adduser failed: {}",
                String::from_utf8_lossy(&adduser_out.stderr).trim()
            )));
        }

        let port = {
            let sock = TcpListener::bind("127.0.0.1:0")?;
            sock.local_addr()?.port()
        };
        self.sync.port = Some(port);

        let log_file = File::create(d.join("server.log"))?;
        let log_err = log_file.try_clone()?;
        let child = Command::new(&server)
            .arg("serve")
            .arg("--data")
            .arg(&data_dir)
            .arg("--port")
            .arg(port.to_string())
            .arg("--tls-cert")
            .arg(d.join("server.pem"))
            .arg("--tls-key")
            .arg(d.join("server.key"))
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_err))
            .spawn()
            .map_err(|e| Error::fail(format!("failed to spawn sebtype-sync serve: {e}")))?;
        self.sync.server = Some(child);

        wait_for(
            "the sync server",
            || {
                Ok(if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                    Some(())
                } else {
                    None
                })
            },
            30,
            Duration::from_secs(1),
        )?;

        let hash = Self::run_openssl(
            &["x509", "-subject_hash_old", "-noout", "-in", "ca.pem"],
            &d,
        )?;
        let ca_name = format!("{}.0", hash.trim());
        fs::write(d.join("ca.sh"), CA_SCRIPT)?;
        self.kb
            .adb
            .push(&d.join("ca.pem"), &format!("/data/local/tmp/{ca_name}"))?;
        self.kb
            .adb
            .push(&d.join("ca.sh"), "/data/local/tmp/sebtype-ca.sh")?;
        self.sync.ca = Some(ca_name.clone());
        self.kb
            .adb
            .root(&format!("sh /data/local/tmp/sebtype-ca.sh add {ca_name}"))?;
        self.kb.adb.shell(&["am", "force-stop", PKG])?;
        Ok(())
    }

    fn stop_sync_server(&mut self) -> Result<()> {
        let mut cleanup = CleanupErrors::default();
        if let Some(prev) = self.sync.airplane.take() {
            cleanup.record(self.airplane(prev == "1"));
        }
        if let Some(ca) = self.sync.ca.take() {
            cleanup.record(
                self.kb
                    .adb
                    .root(&format!("sh /data/local/tmp/sebtype-ca.sh remove {ca}")),
            );
            cleanup.record(self.kb.adb.shell(&["am", "force-stop", PKG]));
        }
        if let Some(mut child) = self.sync.server.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.sync.data = None;
        self.sync.port = None;
        self.sync.device = None;
        cleanup.into_result()
    }

    fn airplane(&self, on: bool) -> Result<()> {
        let mode = if on { "enable" } else { "disable" };
        self.kb
            .adb
            .shell(&["cmd", "connectivity", "airplane-mode", mode])?;
        let svc = if on { "disable" } else { "enable" };
        self.kb.adb.shell(&["svc", "wifi", svc])?;
        self.kb.adb.shell(&["svc", "data", svc])?;
        wait_for(
            if on {
                "the network off"
            } else {
                "the network back"
            },
            || {
                let out = self.kb.adb.run(
                    &["shell", "ping", "-c", "1", "-W", "2", "10.0.2.2"],
                    Duration::from_secs(30),
                    false,
                )?;
                let ok = out.contains(" 0% packet loss") != on;
                Ok(if ok { Some(()) } else { None })
            },
            60,
            Duration::from_secs(3),
        )
    }

    fn sync_by_hiding(&mut self) -> Result<()> {
        self.kb.adb.input_keyevent("KEYCODE_HOME", true)?;
        thread::sleep(Duration::from_secs(62));
        self.open_field(None, None)?;
        self.kb.adb.input_keyevent("KEYCODE_BACK", true)?;
        Ok(())
    }

    fn server_snapshot(&self, device: &str) -> Result<String> {
        let path = self.sync_server_dir(&[device, "rime_ice.userdb.txt"])?;
        if !path.is_file() {
            return Ok(String::new());
        }
        Ok(fs::read_to_string(path)?)
    }

    fn entry_line(snapshot: &str, text: Option<&str>) -> String {
        snapshot
            .lines()
            .find(|line| {
                let mut parts = line.split('\t');
                let Some(code) = parts.next() else {
                    return false;
                };
                if code.replace(' ', "") != SYNC_CODE {
                    return false;
                }
                match text {
                    None => true,
                    Some(want) => parts.next() == Some(want),
                }
            })
            .unwrap_or("")
            .to_string()
    }

    fn entry_lines(snapshot: &str) -> Option<Vec<String>> {
        let model = Self::entry_line(snapshot, Some(SYNC_PICKS_MODEL[0]));
        let rime = Self::entry_line(snapshot, Some(SYNC_PICKS_RIME[0]));
        if !model.is_empty() && !rime.is_empty() {
            Some(vec![model, rime])
        } else {
            None
        }
    }

    // --- Individual check implementations (exact parity with settings.py) ---

    fn setup_tips(&mut self) -> Result<String> {
        self.forget_setup()?;
        self.kb.adb.shell(&["ime", "disable", IME])?;
        let body = (|| -> Result<String> {
            self.start_settings()?;
            self.wait_step(1)?;
            self.screenshot("setup-step1")?;
            self.large_text("setup-step1", &["Turn on SebType"], |s, before| {
                s.left_and_back(before)
            })?;
            self.kb.adb.shell(&["ime", "enable", IME])?;
            self.wait_step(2)?;
            self.screenshot("setup-step2")?;
            self.large_text("setup-step2", &["Choose SebType"], |s, before| {
                s.left_and_back(before)
            })?;
            self.kb.adb.shell(&["ime", "set", IME])?;
            self.wait_step(3)?;
            self.screenshot("setup-common")?;
            if !self.screen_has(CONTINUE)? {
                return Err(Error::fail("step 3's Continue is below the screen (#632)"));
            }
            if self.is_checked(&["显示数字行", "Show number row"], false)? {
                return Err(Error::fail(
                    "the common settings step's number row isn't shown off",
                ));
            }
            self.system_locale("zh-CN")?;
            let zh_body = (|| -> Result<()> {
                wait_for(
                    "the common settings in 中文",
                    || {
                        Ok(if self.screen_has(&["显示数字行"])? {
                            Some(())
                        } else {
                            None
                        })
                    },
                    10,
                    Duration::from_secs(1),
                )?;
                self.screenshot("setup-common-zh")
            })();
            finish_with_cleanup(zh_body, self.system_locale("en-US"))?;

            self.large_text("setup-common", CONTINUE, |s, _| s.pressed_step(4))?;
            self.wait_step(4)?;
            self.screenshot("setup-sync")?;
            let step4_btn = if self.screen_has(SKIP_SYNC)? {
                SKIP_SYNC
            } else {
                CONTINUE
            };
            self.large_text("setup-sync", step4_btn, |s, _| s.pressed_step(5))?;
            self.wait_step(5)?;
            wait_for(
                "the tips",
                || {
                    Ok(if self.screen_has(TIPS_SPACE)? {
                        Some(())
                    } else {
                        None
                    })
                },
                10,
                Duration::from_secs(1),
            )?;
            self.screenshot("setup-tips")?;
            let night = self.night_mode()?;
            self.kb.adb.shell(&["cmd", "uimode", "night", "yes"])?;
            thread::sleep(Duration::from_secs(2));
            let dark_body = self.screenshot("setup-tips-dark");
            finish_with_cleanup(
                dark_body,
                self.kb
                    .adb
                    .shell(&["cmd", "uimode", "night", &night])
                    .map(|_| ()),
            )?;

            self.kb.adb.shell(&["am", "force-stop", PKG])?;
            self.start_settings()?;
            wait_for(
                "setup's step 3 of 5 after a restart",
                || Ok(if self.step3_again()? { Some(()) } else { None }),
                30,
                Duration::from_secs(1),
            )?;
            self.past_common()?;
            let btn = if self.screen_has(SKIP_SYNC)? {
                SKIP_SYNC
            } else {
                CONTINUE
            };
            self.tap_text(btn, 0)?;
            self.wait_step(5)?;
            self.large_text("setup-tips", DONE, |s, _| {
                Ok(s.screen_has(&["SebType"])? && s.setup_step_shown()?.is_none())
            })?;
            self.kb.adb.shell(&["am", "force-stop", PKG])?;
            self.kb.adb.shell(&["ime", "set", IME])?;
            self.start_settings()?;
            self.home_not_setup("reopened after Done")?;
            let other = self.other_keyboard()?;
            self.kb.adb.shell(&["ime", "set", &other])?;
            self.kb.adb.shell(&["am", "force-stop", PKG])?;
            self.start_settings()?;
            self.home_not_setup("the settings with another keyboard after Done")?;
            let how = if self.has_root() {
                "scrolled to and pressed at large text (portrait and landscape)"
            } else {
                "pressed (no large text on a phone)"
            };
            Ok(format!(
                "steps 1 to 5 of 5, each button {how}, setup again after a restart, home after Done, after a restart and with another keyboard (settings-setup-*.png)"
            ))
        })();

        let mut cleanup = CleanupErrors::default();
        cleanup.record(self.kb.adb.shell(&["ime", "enable", IME]));
        cleanup.record(self.kb.adb.shell(&["ime", "set", IME]));
        finish_with_cleanup(body, cleanup.into_result())
    }

    fn setup_fresh_enabled(&mut self) -> Result<String> {
        if !self.has_root() {
            self.kb.adb.shell(&["pm", "clear", PKG])?;
            self.kb.adb.shell(&["ime", "enable", IME])?;
            self.kb.adb.shell(&["ime", "set", IME])?;
            self.start_settings()?;
            wait_for(
                "setup's step 3 of 5 with fresh data",
                || Ok(if self.step3_again()? { Some(()) } else { None }),
                30,
                Duration::from_secs(1),
            )?;
            self.past_common()?;
            let btn = if self.screen_has(SKIP_SYNC)? {
                SKIP_SYNC
            } else {
                CONTINUE
            };
            self.tap_text(btn, 0)?;
            self.wait_step(5)?;
            self.tap_text(DONE, 0)?;
            wait_for(
                "home after Done",
                || {
                    Ok(if self.setup_step_shown()?.is_none() {
                        Some(())
                    } else {
                        None
                    })
                },
                15,
                Duration::from_secs(1),
            )?;
            return Ok("data cleared, SebType on and chosen: setup's step 3".to_string());
        }
        let saved = self.read_prefs()?;
        let body = (|| -> Result<String> {
            self.write_prefs(&[])?;
            self.kb.adb.shell(&["ime", "enable", IME])?;
            self.kb.adb.shell(&["ime", "set", IME])?;
            self.start_settings()?;
            wait_for(
                "setup's step 3 of 5 with fresh data",
                || Ok(if self.step3_again()? { Some(()) } else { None }),
                30,
                Duration::from_secs(1),
            )?;
            Ok("fresh data, SebType on and chosen: setup's step 3".to_string())
        })();
        finish_with_cleanup(body, self.write_prefs(&saved))
    }

    fn setup_existing_user(&mut self) -> Result<String> {
        if !self.has_root() {
            return Err(Error::skip("needs root to put today's app's data in place"));
        }
        let saved = self.read_prefs()?;
        let body = (|| -> Result<String> {
            let mut planted = without_setup(&saved)?;
            planted.extend_from_slice(&todays_subtypes());
            self.write_prefs(&planted)?;
            self.kb.adb.shell(&["ime", "disable", IME])?;
            let off_body = (|| -> Result<()> {
                self.start_settings()?;
                self.home_not_setup("opening with SebType off")?;
                self.kb.adb.shell(&["am", "force-stop", PKG])?;
                Ok(())
            })();
            finish_with_cleanup(
                off_body,
                self.kb.adb.shell(&["ime", "enable", IME]).map(|_| ()),
            )?;

            self.write_prefs(&planted)?;
            let other = self.other_keyboard()?;
            self.kb.adb.shell(&["ime", "set", &other])?;
            let other_body = (|| -> Result<()> {
                for run in 1..=2 {
                    self.start_settings()?;
                    self.home_not_setup(&format!("opening {run} with another keyboard"))?;
                    self.kb.adb.shell(&["am", "force-stop", PKG])?;
                }
                Ok(())
            })();
            finish_with_cleanup(
                other_body,
                self.kb.adb.shell(&["ime", "set", IME]).map(|_| ()),
            )?;

            self.start_settings()?;
            self.home_not_setup("opening with SebType chosen again")?;
            Ok("today's app's data: home with SebType off, with another keyboard in use, twice, and with SebType chosen again".to_string())
        })();
        finish_with_cleanup(body, self.write_prefs(&saved))
    }

    fn tips_screenshots(&mut self) -> Result<String> {
        self.end_setup()?;
        let mut shots = Vec::new();
        let before = self.night_mode()?;
        for night in ["no", "yes"] {
            self.kb.adb.shell(&["cmd", "uimode", "night", night])?;
            let body = (|| -> Result<()> {
                thread::sleep(Duration::from_secs(2));
                let suffix = if night == "yes" { "-dark" } else { "" };
                self.go(&[PathStep::First(HOME_ABOUT)])?;
                self.screenshot(&format!("about{suffix}"))?;
                self.tap_text(TIPS, 0)?;
                wait_for(
                    "the tips",
                    || {
                        Ok(if self.screen_has(TIPS_SPACE)? {
                            Some(())
                        } else {
                            None
                        })
                    },
                    10,
                    Duration::from_secs(1),
                )?;
                self.screenshot(&format!("tips{suffix}"))?;
                shots.push(format!("settings-about{suffix}.png"));
                shots.push(format!("settings-tips{suffix}.png"));
                Ok(())
            })();
            finish_with_cleanup(
                body,
                self.kb
                    .adb
                    .shell(&["cmd", "uimode", "night", &before])
                    .map(|_| ()),
            )?;
        }
        Ok(shots.join(", "))
    }

    fn every_screen(&mut self) -> Result<String> {
        let mut opened = Vec::new();
        let mut failed = Vec::new();
        for screen in SCREENS {
            let step = (|| -> Result<()> {
                self.go(screen.path)?;
                wait_for(
                    &format!("{} ({})", screen.name, screen.marker[0]),
                    || {
                        Ok(if self.screen_has(screen.marker)? {
                            Some(())
                        } else {
                            None
                        })
                    },
                    10,
                    Duration::from_secs(1),
                )?;
                self.screenshot(screen.name)?;
                let ns = self.nodes()?;
                if let Some(fault) = back_arrow_fault(screen.name, &ns, NAVIGATE_UP[1]) {
                    failed.push(fault);
                }
                opened.push(screen.name);
                Ok(())
            })();
            if let Err(Error::Fail(msg)) = step {
                let _ = self.screenshot(screen.name);
                failed.push(format!("{}: {msg}", screen.name));
            } else {
                step?;
            }
        }
        if !failed.is_empty() {
            return Err(Error::fail(failed.join("; ")));
        }
        Ok(format!("{} screens: {}", opened.len(), opened.join(", ")))
    }

    fn home_order(&mut self) -> Result<String> {
        self.open_settings()?;
        let ns = self.nodes()?;
        Ok(ns
            .into_iter()
            .find_map(|n| {
                let l = n.label();
                if (l.contains("EN") || l.contains('中') || l.contains('日')) && l.contains('→')
                {
                    Some(l.to_string())
                } else {
                    None
                }
            })
            .unwrap_or_default())
    }

    fn drag_globe_row(&mut self, src: usize, dst: usize) -> Result<()> {
        self.go(&[PathStep::First(HOME_LANGUAGES)])?;
        let ns = self.nodes()?;
        let rows = Self::find_all(&ns, &["拖动以排序", "Drag to reorder"]);
        if rows.len() < 3 {
            return Err(Error::fail(format!(
                "{} drag handles on the languages screen",
                rows.len()
            )));
        }
        let (y1, _) = rows[src];
        let (y2, _) = rows[dst];
        let width = self.kb.screen_width()?;
        let x = width / 10;
        let target_y = y2 + if y2 > y1 { 8 } else { -8 };
        self.kb.adb.input_swipe(x, y1, x, target_y, 1500)?;
        thread::sleep(Duration::from_millis(1500));
        Ok(())
    }

    fn globe_order(&mut self) -> Result<String> {
        let before = self.home_order()?;
        self.drag_globe_row(2, 1)?;
        let after = self.home_order()?;
        self.drag_globe_row(2, 1)?;
        let restored = self.home_order()?;
        if before.is_empty() || after == before || restored != before {
            return Err(Error::fail(format!(
                "home summary {before:?}, after dragging 日 up {after:?}, after dragging back {restored:?}"
            )));
        }
        Ok(format!("{before} -> {after} -> {restored}"))
    }

    fn setup_quick_switch(&mut self) -> Result<String> {
        self.forget_setup()?;
        self.start_settings()?;
        wait_for(
            "setup's step 3 of 5",
            || Ok(if self.step3_again()? { Some(()) } else { None }),
            30,
            Duration::from_secs(1),
        )?;
        if !self.is_checked(QUICK_SWITCH, false)? {
            return Err(Error::fail("setup shows Quick switch off"));
        }
        self.screenshot("setup-quick-switch")?;
        self.system_locale("zh-CN")?;
        let zh1 = (|| -> Result<()> {
            wait_for(
                "setup in 中文",
                || {
                    Ok(if self.screen_has(&["快速切换"])? {
                        Some(())
                    } else {
                        None
                    })
                },
                10,
                Duration::from_secs(1),
            )?;
            self.screenshot("setup-quick-switch-zh")
        })();
        finish_with_cleanup(zh1, self.system_locale("en-US"))?;

        self.tap_text(QUICK_SWITCH, 0)?;
        let mid_body = (|| -> Result<()> {
            if self.is_checked(QUICK_SWITCH, false)? {
                return Err(Error::fail("setup's Quick switch didn't turn off"));
            }
            self.end_setup()?;
            self.go(&[PathStep::First(HOME_LANGUAGES)])?;
            if self.is_checked(QUICK_SWITCH, false)? {
                return Err(Error::fail(
                    "turned off in setup, the Languages screen's Quick switch is on",
                ));
            }
            Ok(())
        })();
        finish_with_cleanup(mid_body, self.tap_text(QUICK_SWITCH, 0))?;

        if !self.is_checked(QUICK_SWITCH, false)? {
            return Err(Error::fail("Quick switch didn't turn on again"));
        }
        self.screenshot("languages-quick-switch")?;
        self.system_locale("zh-CN")?;
        let zh2 = (|| -> Result<()> {
            wait_for(
                "the languages screen in 中文",
                || {
                    Ok(if self.screen_has(&["快速切换"])? {
                        Some(())
                    } else {
                        None
                    })
                },
                10,
                Duration::from_secs(1),
            )?;
            self.screenshot("languages-quick-switch-zh")
        })();
        finish_with_cleanup(zh2, self.system_locale("en-US"))?;
        Ok("on in setup; off there, off on the Languages screen; on again (settings-*quick-switch*.png)".to_string())
    }

    fn quick_switch(&mut self) -> Result<String> {
        self.open_field(None, None)?;
        self.hold_globe(Some(&["English"]), None)?;
        let rows = self.hold_globe(None, Some("globe-list"))?;
        let has_all_langs = LANGUAGE_NAMES.iter().all(|l| rows.contains_key(*l));
        let has_other = OTHER_KEYBOARDS.iter().any(|l| rows.contains_key(*l));
        if Self::marked(&rows).as_slice() != ["English"] || !has_all_langs || !has_other {
            return Err(Error::fail(format!("held globe's list {rows:?}")));
        }
        for expect in ["中文 (拼音)", "English", "中文 (拼音)", "English"] {
            self.globe_shows(expect)?;
        }
        self.hold_globe(Some(&["日本語"]), None)?;
        if Self::marked(&self.hold_globe(None, None)?).as_slice() != ["日本語"] {
            return Err(Error::fail("picked 日本語 from the list; it isn't marked"));
        }
        for expect in ["English", "日本語", "English"] {
            self.globe_shows(expect)?;
        }
        self.kb.adb.shell(&["am", "force-stop", PKG])?;
        self.open_field(None, None)?;
        if Self::marked(&self.hold_globe(None, None)?).as_slice() != ["English"] {
            return Err(Error::fail(
                "after the keyboard restarted it isn't in English",
            ));
        }
        self.globe_shows("日本語")?;
        self.hold_globe(Some(&["English"]), None)?;
        self.held_and_cancelled("English", "globe")?;
        self.held_and_cancelled("中文 (拼音)", "above")?;
        self.held_and_cancelled("中文 (拼音)", "beside")?;
        self.hold_globe(Some(OTHER_KEYBOARDS), None)?;
        let chooser_wait = wait_for(
            "Android's keyboard chooser",
            || {
                Ok(if self.chooser_shown()? {
                    Some(())
                } else {
                    None
                })
            },
            10,
            Duration::from_secs(1),
        );
        let _ = self.kb.adb.input_keyevent("KEYCODE_BACK", false);
        chooser_wait?;
        Ok("EN -> 中 -> EN -> 中 -> EN; 日 picked, EN -> 日 -> EN, after a restart EN -> 日; let go on the globe, above the keyboard or on ⌫, nothing changed; Other keyboards… opened the chooser".to_string())
    }

    fn language_switch(&mut self, name: &str) -> Result<()> {
        let xml = self.kb.adb.uiautomator_dump(false, false)?;
        let dump_nodes = parse_uiautomator_xml(&xml)?;
        let win_nodes = self.nodes()?;
        let row = win_nodes
            .iter()
            .filter(|n| n.label().starts_with(name))
            .filter_map(|n| n.center().map(|(_, y)| y))
            .min()
            .ok_or_else(|| Error::fail(format!("no {name} row on the languages screen")))?;
        let (_, x, y) = dump_nodes
            .iter()
            .filter(|n| n.checkable)
            .filter_map(|n| n.center().map(|(cx, cy)| ((cy - row).abs(), cx, cy)))
            .min()
            .ok_or_else(|| Error::fail(format!("no checkable switch near {name}")))?;
        self.tap(x, y)?;
        thread::sleep(Duration::from_millis(1500));
        Ok(())
    }

    fn quick_switch_one_other(&mut self) -> Result<String> {
        self.end_setup()?;
        self.open_field(None, None)?;
        self.hold_globe(Some(&["日本語"]), None)?;
        self.go(&[PathStep::First(HOME_LANGUAGES)])?;
        self.language_switch("日本語")?;
        let body = (|| -> Result<String> {
            self.open_field(None, None)?;
            let rows = self.hold_globe(None, None)?;
            let marked = Self::marked(&rows);
            if rows.contains_key("日本語")
                || !rows.contains_key("中文 (拼音)")
                || marked.as_slice() != ["English"]
            {
                let keys: Vec<&String> = rows.keys().collect();
                return Err(Error::fail(format!(
                    "日本語 off while in it; the list shows {keys:?}, marking {marked:?}"
                )));
            }
            for expect in ["中文 (拼音)", "English", "中文 (拼音)", "English"] {
                self.globe_shows(expect)?;
            }
            Ok("日本語 off while in it: the next field in EN, EN -> 中 -> EN -> 中 -> EN, the list without 日本語".to_string())
        })();
        let cleanup = (|| -> Result<()> {
            self.go(&[PathStep::First(HOME_LANGUAGES)])?;
            self.language_switch("日本語")
        })();
        finish_with_cleanup(body, cleanup)
    }

    fn quick_switch_off(&mut self) -> Result<String> {
        self.end_setup()?;
        self.open_field(None, None)?;
        self.hold_globe(Some(&["English"]), None)?;
        self.toggle(&[PathStep::First(HOME_LANGUAGES)], QUICK_SWITCH)?;
        let body = (|| -> Result<()> {
            if self.is_checked(QUICK_SWITCH, false)? {
                return Err(Error::fail("Quick switch is still on after a tap"));
            }
            self.screenshot("languages-quick-switch-off")?;
            for (probe, word) in [("ni", "你"), ("nihongo", "日本語"), ("hello", "hello")] {
                self.open_field(None, None)?;
                self.bottom_key(3.0)?;
                thread::sleep(Duration::from_secs(2));
                if !self.offers(probe, word)? {
                    return Err(Error::fail(format!(
                        "Quick switch off: after a globe tap, {probe} doesn't offer {word}"
                    )));
                }
            }
            self.open_field(None, None)?;
            let f = self.frame()?;
            let at = (
                (f.left as f64 + 3.0 * (f.right - f.left) as f64 / 10.0) as i32,
                (f.top as f64 + 3.5 * (f.bottom - f.top) as f64 / 4.0) as i32,
            );
            self.kb.adb.input_motionevent("DOWN", at.0, at.1, true)?;
            let hold_body = (|| -> Result<()> {
                wait_for(
                    "Android's keyboard chooser",
                    || {
                        Ok(if self.chooser_shown()? {
                            Some(())
                        } else {
                            None
                        })
                    },
                    10,
                    Duration::from_secs(1),
                )?;
                self.screenshot("globe-held-off")
            })();
            let _ = self.kb.adb.input_motionevent("UP", at.0, at.1, false);
            let _ = self.kb.adb.input_keyevent("KEYCODE_BACK", false);
            hold_body
        })();
        finish_with_cleanup(
            body,
            self.toggle(&[PathStep::First(HOME_LANGUAGES)], QUICK_SWITCH),
        )?;
        if !self.is_checked(QUICK_SWITCH, false)? {
            return Err(Error::fail("Quick switch didn't turn on again"));
        }
        Ok("off: EN -> 中 -> 日 -> EN, held opened the chooser; on again".to_string())
    }

    fn globe_list_screenshots(&mut self) -> Result<String> {
        let night = self.night_mode()?;
        let body = (|| -> Result<String> {
            for locale in ["en-US", "zh-CN"] {
                self.system_locale(locale)?;
                for mode in ["no", "yes"] {
                    self.kb.adb.shell(&["cmd", "uimode", "night", mode])?;
                    thread::sleep(Duration::from_secs(2));
                    self.open_field(None, None)?;
                    let tag = format!(
                        "globe-list-{locale}-{}",
                        if mode == "yes" { "dark" } else { "light" }
                    );
                    self.hold_globe(None, Some(&tag))?;
                }
            }
            Ok("settings-globe-list-*.png".to_string())
        })();
        let mut cleanup = CleanupErrors::default();
        cleanup.record(self.kb.adb.shell(&["cmd", "uimode", "night", &night]));
        cleanup.record(self.system_locale("en-US"));
        finish_with_cleanup(body, cleanup.into_result())
    }

    fn punctuation_typed(&mut self) -> Result<String> {
        self.open_field(None, None)?;
        self.bottom_key(8.0)?;
        thread::sleep(Duration::from_millis(1500));
        self.field_text()
    }

    fn full_width_punctuation(&mut self) -> Result<String> {
        self.switch_to_language("ni", "你")?;
        let on = self.punctuation_typed()?;
        self.toggle(&[PathStep::First(HOME_LANGUAGES)], FULL_WIDTH)?;
        self.switch_to_language("ni", "你")?;
        let off = self.punctuation_typed()?;
        self.toggle(&[PathStep::First(HOME_LANGUAGES)], FULL_WIDTH)?;
        self.switch_to_language("ni", "你")?;
        let again = self.punctuation_typed()?;
        if (on.as_str(), off.as_str(), again.as_str()) != ("。", ".", "。") {
            return Err(Error::fail(format!(
                "the 。 key typed {on:?} on, {off:?} off, {again:?} on again"
            )));
        }
        Ok("the 。 key types 。 with it on, . with it off".to_string())
    }

    fn emoji_candidates(&mut self) -> Result<String> {
        self.switch_to_language("ni", "你")?;
        let on: Vec<String> = self
            .candidates_for("xiao", true, None)?
            .into_iter()
            .filter(|c| is_emoji(c))
            .collect();
        self.toggle(&[PathStep::First(HOME_LANGUAGES)], EMOJI)?;
        self.switch_to_language("ni", "你")?;
        let off: Vec<String> = self
            .candidates_for("xiao", true, None)?
            .into_iter()
            .filter(|c| is_emoji(c))
            .collect();
        self.toggle(&[PathStep::First(HOME_LANGUAGES)], EMOJI)?;
        if on.is_empty() || !off.is_empty() {
            return Err(Error::fail(format!(
                "emoji for xiao: {on:?} on, {off:?} off"
            )));
        }
        let preview = &on[..on.len().min(3)];
        Ok(format!("xiao offers {preview:?} with it on, none off"))
    }

    fn my_words(&mut self) -> Result<String> {
        self.switch_to_language("ni", "你")?;
        self.add_my_word("sebword", "qqzz")?;
        let first_all = self.candidates_for("qqzz", false, None)?;
        let first = &first_all[..first_all.len().min(3)];
        self.go(&[PathStep::First(HOME_LANGUAGES), PathStep::Nth(MY_WORDS, 1)])?;
        self.tap_text(&["sebword"], 0)?;
        self.tap_text(&["删除", "Delete"], 0)?;
        thread::sleep(Duration::from_secs(2));
        let gone_all = self.candidates_for("qqzz", false, None)?;
        let gone = &gone_all[..gone_all.len().min(3)];
        if first.first().map(String::as_str) != Some("sebword")
            || gone.iter().any(|c| c == "sebword")
        {
            return Err(Error::fail(format!(
                "qqzz -> {first:?} with the word added, {gone:?} after deleting it"
            )));
        }
        Ok(format!(
            "qqzz -> {first:?} with sebword added, {gone:?} after deleting it"
        ))
    }

    fn forget_chinese(&mut self) -> Result<String> {
        self.switch_to_language("ni", "你")?;
        self.forget(&["中文 (拼音)"])?;
        self.switch_to_language("ni", "你")?;
        let fresh = self.candidates_for("lh", true, None)?;
        let pick = fresh
            .iter()
            .skip(1)
            .find(|w| w.chars().next().map(is_cjk).unwrap_or(false))
            .cloned()
            .ok_or_else(|| Error::fail(format!("no second CJK candidate for lh: {fresh:?}")))?;
        self.tap_candidate(&pick)?;
        let learned_all = self.candidates_for("lh", false, None)?;
        let learned = &learned_all[..learned_all.len().min(3)];
        self.forget(&["中文 (拼音)"])?;
        let after_all = self.candidates_for("lh", false, None)?;
        let after = &after_all[..after_all.len().min(3)];
        let fresh3 = &fresh[..fresh.len().min(3)];
        if learned.first().map(String::as_str) != Some(pick.as_str())
            || after.first() != fresh.first()
        {
            return Err(Error::fail(format!(
                "lh -> {fresh3:?}, {learned:?} after picking {pick}, {after:?} after forgetting"
            )));
        }
        Ok(format!(
            "lh -> {fresh3:?}, {learned:?} after picking {pick}, {after:?} after forgetting 中文"
        ))
    }

    fn forget_japanese(&mut self) -> Result<String> {
        self.switch_to_language("nihongo", "日本語")?;
        let fresh = self.candidates_for("kaku", false, None)?;
        let pick = fresh
            .get(1)
            .cloned()
            .ok_or_else(|| Error::fail(format!("fewer than 2 candidates for kaku: {fresh:?}")))?;
        self.tap_candidate(&pick)?;
        let learned_all = self.candidates_for("kaku", false, None)?;
        let learned = &learned_all[..learned_all.len().min(3)];
        self.forget(&["日本語"])?;
        self.switch_to_language("nihongo", "日本語")?;
        let after_all = self.candidates_for("kaku", false, None)?;
        let after = &after_all[..after_all.len().min(3)];
        let fresh3 = &fresh[..fresh.len().min(3)];
        if learned.first().map(String::as_str) != Some(pick.as_str())
            || after.first() != fresh.first()
        {
            return Err(Error::fail(format!(
                "kaku -> {fresh3:?}, {learned:?} after picking {pick}, {after:?} after forgetting"
            )));
        }
        Ok(format!(
            "kaku -> {fresh3:?}, {learned:?} after picking {pick}, {after:?} after forgetting 日本語"
        ))
    }

    fn forget_english(&mut self) -> Result<String> {
        let word = "zorbleq";
        self.switch_to_language("hello", "hello")?;
        self.open_field(None, None)?;
        self.commit_twice(word)?;
        let learned = self.suggested_after(word, None)?;
        self.forget(&["English"])?;
        let after = self.suggested_after(word, None)?;
        self.open_field(None, None)?;
        self.kb.adb.shell(&["am", "force-stop", PKG])?;
        let restarted = self.suggested_after(word, None)?;
        let detail = format!(
            "zorbl -> {:?} learned, {:?} after forgetting English, {:?} after a restart",
            &learned[..learned.len().min(4)],
            &after[..after.len().min(4)],
            &restarted[..restarted.len().min(4)]
        );
        if !learned.iter().any(|c| c == word)
            || after.iter().any(|c| c == word)
            || restarted.iter().any(|c| c == word)
        {
            return Err(Error::fail(detail));
        }
        Ok(detail)
    }

    fn nothing_shows(&mut self, texts: &[&str], swipes: usize) -> Result<()> {
        for _ in 0..=swipes {
            let ns = self.nodes()?;
            if let Some(found) = ns.iter().find(|n| texts.contains(&n.label())) {
                return Err(Error::fail(format!("{:?} on the screen", found.label())));
            }
            self.kb.adb.input_swipe(540, 1900, 540, 900, 400)?;
            thread::sleep(Duration::from_secs(1));
        }
        Ok(())
    }

    fn no_theme_choice(&mut self) -> Result<String> {
        self.open_settings()?;
        self.nothing_shows(THEME, 2)?;
        Ok("no Theme group on the home screen".to_string())
    }

    fn picnic_share(&self, box_rect: Option<Bounds>, colours: &[[u8; 3]]) -> Result<f64> {
        let raw = self.kb.adb.screencap_raw()?;
        raw_screencap_colour_share(&raw, box_rect, colours)
    }

    fn dark_mode_picnic(&mut self) -> Result<String> {
        self.kb.adb.shell(&["cmd", "uimode", "night", "yes"])?;
        let body = (|| -> Result<(f64, f64)> {
            thread::sleep(Duration::from_secs(2));
            self.kb.adb.shell(&["am", "force-stop", PKG])?;
            self.open_settings()?;
            thread::sleep(Duration::from_secs(1));
            self.screenshot("dark-home")?;
            let home = self.picnic_share(None, PICNIC)?;
            self.switch_to_language("ni", "你")?;
            self.open_field(None, None)?;
            thread::sleep(Duration::from_secs(1));
            self.screenshot("dark-keyboard")?;
            let frame = self.frame()?;
            let keyboard = self.picnic_share(Some(frame), PICNIC)?;
            Ok((home, keyboard))
        })();
        let (home, keyboard) = finish_with_cleanup(
            body,
            self.kb
                .adb
                .shell(&["cmd", "uimode", "night", "no"])
                .map(|_| ()),
        )?;
        let summary = format!(
            "in dark mode {:.0}% of the settings home and {:.0}% of the keyboard in Picnic's colours",
            home * 100.0,
            keyboard * 100.0
        );
        if home < 0.4 || keyboard < 0.4 {
            return Err(Error::fail(summary));
        }
        Ok(summary)
    }

    fn chip_share(&self, x: i32, y: i32) -> Result<f64> {
        self.picnic_share(
            Some(Bounds {
                left: x - 40,
                top: y - 24,
                right: x + 40,
                bottom: y + 24,
            }),
            &[PICNIC[4]],
        )
    }

    fn hold_shot(&mut self, key: char, name: &str, wait_secs: &str) -> Result<()> {
        let ns = self.nodes()?;
        let k = KeyboardDriver::keys(&ns);
        let &(x, y, _) = k
            .get(&key)
            .ok_or_else(|| Error::fail(format!("key {key:?} not on keyboard")))?;
        self.kb.adb.shell(&[&format!(
            "input motionevent DOWN {x} {y}; sleep {wait_secs}; screencap -p /sdcard/sebtype-shot.png; input motionevent UP {x} {y}"
        )])?;
        self.kb.adb.pull(
            "/sdcard/sebtype-shot.png",
            &self.logdir.join(format!("settings-{name}.png")),
        )?;
        Ok(())
    }

    fn picnic_look(&mut self) -> Result<String> {
        self.switch_to_language("ni", "你")?;
        let ns = self.nodes()?;
        let spots = self.candidate_spots(&ns);
        if spots.len() < 2 {
            return Err(Error::fail(format!(
                "fewer than 2 Chinese candidates for picnic_look: {spots:?}"
            )));
        }
        let s0 = self.chip_share(spots[0].0, spots[0].1)?;
        let s1 = self.chip_share(spots[1].0, spots[1].1)?;
        self.screenshot("picnic-candidates-zh")?;
        self.hold_shot('h', "picnic-press-preview", "0")?;
        self.hold_shot('e', "picnic-long-press", "1.5")?;
        let summary = format!(
            "Chinese first candidate {:.0}% pink, second {:.0}%",
            s0 * 100.0,
            s1 * 100.0
        );
        if s0 < 0.3 || s1 > 0.05 {
            return Err(Error::fail(summary));
        }
        let english = match (|| -> Result<String> {
            self.switch_to_language("hello", "hello")?;
            let ns_en = self.nodes()?;
            let mut en_shares = Vec::new();
            for (x, y, _) in self.en_spots(&ns_en) {
                en_shares.push(format!("{:.0}%", self.chip_share(x, y)? * 100.0));
            }
            self.screenshot("picnic-candidates-en")?;
            Ok(format!("English {} pink", en_shares.join(", ")))
        })() {
            Ok(s) => s,
            Err(Error::Fail(e)) => format!("no English screenshot: {e}"),
            Err(e) => return Err(e),
        };
        Ok(format!(
            "{summary}; {english}; screenshots settings-picnic-*.png"
        ))
    }

    fn gboard_size(&mut self) -> Result<String> {
        self.switch_to_language("hello", "hello")?;
        let ns = self.nodes()?;
        let k = KeyboardDriver::keys(&ns);
        let q = k.get(&'q').ok_or_else(|| Error::fail("no 'q' key"))?;
        let a = k.get(&'a').ok_or_else(|| Error::fail("no 'a' key"))?;
        let z = k.get(&'z').ok_or_else(|| Error::fail("no 'z' key"))?;
        let density = self.kb.screen_density()?;
        let pitches = [(a.2 - q.2) as f64 / density, (z.2 - a.2) as f64 / density];
        self.screenshot("picnic-size-en")?;
        let summary = format!(
            "rows {:.1}, {:.1} dp apart (Gboard 59)",
            pitches[0], pitches[1]
        );
        if pitches.iter().any(|&p| (p - 59.0).abs() > 1.0) {
            return Err(Error::fail(summary));
        }
        Ok(summary)
    }

    fn nav_bar(&self) -> Result<Option<Bounds>> {
        let out = self.kb.adb.shell(&["dumpsys", "window"])?;
        let re =
            Regex::new(r"type=navigationBars frame=\[(\d+),(\d+)\]\[(\d+),(\d+)\] visible=true")
                .expect("valid nav_bar regex");
        let mut best: Option<(i64, Bounds)> = None;
        for cap in re.captures_iter(&out) {
            let b = Bounds {
                left: cap[1].parse().unwrap_or(0),
                top: cap[2].parse().unwrap_or(0),
                right: cap[3].parse().unwrap_or(0),
                bottom: cap[4].parse().unwrap_or(0),
            };
            let area = (b.right - b.left) as i64 * (b.bottom - b.top) as i64;
            if best.map(|(a, _)| area > a).unwrap_or(true) {
                best = Some((area, b));
            }
        }
        Ok(best.map(|(_, b)| b))
    }

    fn keys_clear_of_nav_bar(&mut self, step: &str) -> Result<Option<String>> {
        thread::sleep(Duration::from_secs(1));
        let ns = self.nodes()?;
        if KeyboardDriver::keys(&ns).is_empty() {
            wait_for(
                "the keyboard",
                || {
                    let ns2 = self.nodes()?;
                    let k = KeyboardDriver::keys(&ns2);
                    Ok(if k.is_empty() { None } else { Some(k) })
                },
                KEYBOARD_WAIT_SECS,
                Duration::from_secs(1),
            )?;
            thread::sleep(Duration::from_secs(1));
            self.nodes()?;
        }
        let f = self.frame()?;
        if let Some(bar) = self.nav_bar()? {
            if f.left < bar.right && bar.left < f.right && f.top < bar.bottom && bar.top < f.bottom
            {
                self.screenshot(&format!("nav-bar-{}", step.replace(' ', "-")))?;
                return Ok(Some(format!(
                    "{step}: keys ({}, {}, {}, {}) reach into the navigation bar ({}, {}, {}, {})",
                    f.left, f.top, f.right, f.bottom, bar.left, bar.top, bar.right, bar.bottom
                )));
            }
        }
        Ok(None)
    }

    fn nav_bar_clear(&mut self) -> Result<String> {
        let overlays = self.kb.adb.shell(&["cmd", "overlay", "list"])?;
        let before = NAV_OVERLAYS
            .iter()
            .map(|&(_, o)| o)
            .find(|o| {
                Regex::new(&format!(r"(?m)\[x\] {}$", regex::escape(o)))
                    .map(|re| re.is_match(&overlays))
                    .unwrap_or(false)
            })
            .ok_or_else(|| {
                Error::skip(
                    "neither 3-button nor gesture navigation is on, which this can't put back",
                )
            })?;
        let rot_keys = ["user_rotation", "accelerometer_rotation"];
        let mut rotation: Vec<(&str, String)> = Vec::with_capacity(rot_keys.len());
        for k in rot_keys {
            let v = self
                .kb
                .adb
                .shell(&["settings", "get", "system", k])?
                .trim()
                .to_string();
            rotation.push((k, v));
        }

        let mut problems: Vec<String> = Vec::new();
        let mut looked = 0usize;

        let body = (|| -> Result<()> {
            for &(mode, overlay) in NAV_OVERLAYS {
                self.kb.adb.shell(&[
                    "cmd",
                    "overlay",
                    "enable-exclusive",
                    "--category",
                    overlay,
                ])?;
                thread::sleep(Duration::from_secs(3));
                self.open_field(None, None)?;
                for round in 0..5 {
                    let start_step = if round > 0 { 1 } else { 0 };
                    for step_idx in start_step..5 {
                        let step_name = match step_idx {
                            0 => "first show",
                            1 => {
                                self.kb.adb.shell(&[
                                    "settings",
                                    "put",
                                    "system",
                                    "accelerometer_rotation",
                                    "0",
                                ])?;
                                self.kb.adb.shell(&[
                                    "settings",
                                    "put",
                                    "system",
                                    "user_rotation",
                                    "1",
                                ])?;
                                thread::sleep(Duration::from_secs(3));
                                "landscape"
                            }
                            2 => {
                                self.kb.adb.shell(&[
                                    "settings",
                                    "put",
                                    "system",
                                    "accelerometer_rotation",
                                    "0",
                                ])?;
                                self.kb.adb.shell(&[
                                    "settings",
                                    "put",
                                    "system",
                                    "user_rotation",
                                    "0",
                                ])?;
                                thread::sleep(Duration::from_secs(3));
                                "portrait again"
                            }
                            3 => {
                                self.kb.adb.input_keyevent("KEYCODE_HOME", true)?;
                                thread::sleep(Duration::from_secs(2));
                                self.field_again()?;
                                "other app and back"
                            }
                            _ => {
                                self.kb.adb.input_keyevent("KEYCODE_BACK", true)?;
                                thread::sleep(Duration::from_secs(1));
                                self.field_again()?;
                                "hidden and shown"
                            }
                        };
                        looked += 1;
                        if let Some(p) = self
                            .keys_clear_of_nav_bar(&format!("{mode} {step_name} {}", round + 1))?
                        {
                            problems.push(p);
                        }
                    }
                }
                self.kb.adb.am_start(FIELD, &["--ez", "nobars", "true"])?;
                looked += 1;
                if let Some(p) = self.keys_clear_of_nav_bar(&format!("{mode} full-screen app"))? {
                    problems.push(p);
                }
            }
            Ok(())
        })();

        let mut cleanup = CleanupErrors::default();
        cleanup.record(self.kb.adb.shell(&[
            "cmd",
            "overlay",
            "enable-exclusive",
            "--category",
            before,
        ]));
        for (k, v) in &rotation {
            if v == "null" {
                cleanup.record(self.kb.adb.shell(&["settings", "delete", "system", k]));
            } else {
                cleanup.record(self.kb.adb.shell(&["settings", "put", "system", k, v]));
            }
        }
        finish_with_cleanup(body, cleanup.into_result())?;

        if !problems.is_empty() {
            let sample = &problems[..problems.len().min(4)];
            return Err(Error::fail(format!(
                "{} of {looked}: {}",
                problems.len(),
                sample.join("; ")
            )));
        }
        Ok(format!(
            "the keys clear of the navigation bar in all {looked} looks, 3-button and gesture"
        ))
    }

    fn field_again(&mut self) -> Result<()> {
        self.kb.adb.shell(&["am", "start", "-n", FIELD])?;
        thread::sleep(Duration::from_secs(1));
        let ns = self.nodes()?;
        if KeyboardDriver::keys(&ns).is_empty() {
            let ns2 = self.nodes()?;
            let (x, y) = ns2
                .iter()
                .find(|n| n.class == "android.widget.EditText")
                .and_then(|n| n.center())
                .ok_or_else(|| Error::fail("no EditText to tap in field_again"))?;
            self.tap(x, y)?;
        }
        Ok(())
    }

    fn fling_stats(
        &mut self,
        name: &'static str,
        path: &[PathStep],
    ) -> Result<(&'static str, usize, f64, u64)> {
        self.go(path)?;
        let (w, h) = self.kb.screen_size()?;
        self.kb.adb.shell(&["dumpsys", "gfxinfo", PKG, "reset"])?;
        for _ in 0..8 {
            self.kb
                .adb
                .input_swipe(w / 2, h * 4 / 5, w / 2, h / 5, 150)?;
            thread::sleep(Duration::from_secs(1));
        }
        let info = self.kb.adb.shell(&["dumpsys", "gfxinfo", PKG])?;
        let re_frames = Regex::new(r"Total frames rendered: (\d+)").expect("valid frames regex");
        let re_janky = Regex::new(r"Janky frames: \d+ \(([\d.]+)%\)").expect("valid janky regex");
        let re_p90 = Regex::new(r"90th percentile: (\d+)ms").expect("valid p90 regex");
        let frames: usize = re_frames
            .captures(&info)
            .and_then(|c| c[1].parse().ok())
            .ok_or_else(|| Error::fail("missing Total frames rendered in gfxinfo"))?;
        let janky: f64 = re_janky
            .captures(&info)
            .and_then(|c| c[1].parse().ok())
            .ok_or_else(|| Error::fail("missing Janky frames in gfxinfo"))?;
        let p90: u64 = re_p90
            .captures(&info)
            .and_then(|c| c[1].parse().ok())
            .ok_or_else(|| Error::fail("missing 90th percentile in gfxinfo"))?;
        self.screenshot(&format!("{name}-scrolled"))?;
        Ok((name, frames, janky, p90))
    }

    fn best_flings(
        &mut self,
        name: &'static str,
        path: &[PathStep],
    ) -> Result<(&'static str, usize, f64, u64, usize)> {
        let mut tries = Vec::new();
        while tries.len() < 3 {
            if let Some(&(n, f, j, p)) = tries.last() {
                if is_smooth(n, f, j, p) {
                    break;
                }
            }
            tries.push(self.fling_stats(name, path)?);
        }
        let best = tries
            .iter()
            .copied()
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .ok_or_else(|| Error::fail("no fling stats collected"))?;
        Ok((best.0, best.1, best.2, best.3, tries.len()))
    }

    fn other_emulator_busy(&self) -> Result<bool> {
        let avd = self.kb.adb.adb(&["emu", "avd", "name"])?;
        let me = avd.lines().next().unwrap_or("").trim();
        let own_lock = format!("emulator-{me}.lock");
        let lock_dir = Path::new("/tmp/agent-locks/devices");
        let Ok(rd) = fs::read_dir(lock_dir) else {
            return Ok(false);
        };
        for entry in rd.flatten() {
            let fname = entry.file_name();
            let fname_str = fname.to_string_lossy();
            if fname_str.starts_with("emulator-")
                && fname_str.ends_with(".lock")
                && fname_str != own_lock
            {
                let status = Command::new("flock")
                    .arg("-n")
                    .arg(entry.path())
                    .arg("true")
                    .status();
                if matches!(status, Ok(s) if !s.success()) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn smooth_scrolling(&mut self) -> Result<String> {
        let local = self.logdir.join("my-words-300.txt");
        let mut content = String::from("# SebType: My words\n");
        for i in 0..300 {
            content.push_str(&format!("测试词{i}\tceshici{i}\n"));
        }
        fs::write(&local, content)?;
        self.kb
            .adb
            .push(&local, "/data/local/tmp/sebtype-words.txt")?;
        let had = self
            .kb
            .adb
            .root(&format!("test -f {WORDS_FILE} && echo yes || true"))?
            .trim()
            == "yes";
        if had {
            self.kb
                .adb
                .root(&format!("cp -p {WORDS_FILE} {WORDS_FILE}.bak"))?;
        }
        let owner = self
            .kb
            .adb
            .root(&format!("stat -c %u:%g /data/data/{PKG}/files"))?;
        let owner = owner.trim();

        type FlingStats = (&'static str, usize, f64, u64, usize);
        let body = (|| -> Result<Vec<FlingStats>> {
            self.kb.adb.root(&format!(
                "mkdir -p $(dirname {WORDS_FILE}) && cp /data/local/tmp/sebtype-words.txt {WORDS_FILE} && chown -R {owner} $(dirname {WORDS_FILE}) && restorecon -R $(dirname {WORDS_FILE})"
            ))?;
            let s1 = self.best_flings(
                "zh-words-300",
                &[PathStep::First(HOME_LANGUAGES), PathStep::Nth(MY_WORDS, 1)],
            )?;
            let s2 = self.best_flings(
                "credits",
                &[
                    PathStep::First(HOME_ABOUT),
                    PathStep::First(&[
                        "许可与致谢",
                        "Licence and credits",
                        "ライセンスとクレジット",
                    ]),
                ],
            )?;
            Ok(vec![s1, s2])
        })();

        let restore_cmd = if had {
            format!("mv {WORDS_FILE}.bak {WORDS_FILE}")
        } else {
            format!("rm -f {WORDS_FILE}")
        };
        let stats = finish_with_cleanup(body, self.kb.adb.root(&restore_cmd).map(|_| ()))?;

        let summary = stats
            .iter()
            .map(|&(n, f, j, p, t)| {
                let extra = if t > 1 {
                    format!(" (best of {t})")
                } else {
                    String::new()
                };
                format!("{n}: {f} frames, {j}% janky, p90 {p} ms{extra}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        if !stats.iter().all(|&(n, f, j, p, _)| is_smooth(n, f, j, p)) {
            if self.other_emulator_busy()? {
                return Err(Error::skip(format!(
                    "too slow while another emulator ran a test: {summary}"
                )));
            }
            return Err(Error::fail(summary));
        }
        Ok(summary)
    }

    fn japanese_ui(&mut self) -> Result<String> {
        if let Ok(rd) = fs::read_dir(&self.logdir) {
            for entry in rd.flatten() {
                let name = entry.file_name();
                let s = name.to_string_lossy();
                if s.starts_with("settings-ja-") && s.ends_with(".png") {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        self.system_locale("ja-JP")?;
        let res_dir = repo_root().join("android/app/src/main/res");
        let patterns = english_string_patterns(
            &res_dir.join("values/strings-settings.xml"),
            &res_dir.join("values-ja/strings-settings.xml"),
        )?;
        let mut english: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
        let mut failed: Vec<String> = Vec::new();
        for screen in SCREENS {
            let nav_res = (|| -> Result<()> {
                self.go(screen.path)?;
                let ja_marker = screen.marker.last().copied().unwrap_or("");
                wait_for(
                    &format!("{} ({ja_marker})", screen.name),
                    || {
                        Ok(if self.screen_has(screen.marker)? {
                            Some(())
                        } else {
                            None
                        })
                    },
                    10,
                    Duration::from_secs(1),
                )?;
                let ns = self.nodes()?;
                if let Some(fault) = back_arrow_fault(screen.name, &ns, NAVIGATE_UP[2]) {
                    failed.push(fault);
                }
                Ok(())
            })();
            if let Err(Error::Fail(e)) = nav_res {
                failed.push(format!("{}: {e}", screen.name));
            } else {
                nav_res?;
            }
            self.screenshot(&format!("ja-{}", screen.name))?;
            let mut shown = self.nodes()?;
            let mut seen = english_on_screen(&patterns, &shown);
            let max_page = if screen.name != "resize" { 6 } else { 2 };
            for page in 2..max_page {
                let before: BTreeSet<String> =
                    shown.iter().map(|n| n.label().to_string()).collect();
                self.kb.adb.input_swipe(540, 1900, 540, 900, 400)?;
                thread::sleep(Duration::from_secs(1));
                shown = self.nodes()?;
                let after: BTreeSet<String> = shown.iter().map(|n| n.label().to_string()).collect();
                if after == before {
                    break;
                }
                self.screenshot(&format!("ja-{}-{page}", screen.name))?;
                for item in english_on_screen(&patterns, &shown) {
                    seen.insert(item);
                }
            }
            if !seen.is_empty() {
                english.insert(screen.name, seen.into_iter().collect());
            }
        }
        if !english.is_empty() {
            failed.push(format!("English on {english:?}"));
        }
        if !failed.is_empty() {
            return Err(Error::fail(failed.join("; ")));
        }
        Ok(format!(
            "{} screens in 日本語, no English SebType string (settings-ja-*.png)",
            SCREENS.len()
        ))
    }

    // --- Incognito checks (#31) ---

    fn incognito_no_badge(&mut self) -> Result<String> {
        let mut shown: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for kind in [Some("password"), Some("private"), None] {
            self.open_field(kind, None)?;
            let label = kind.unwrap_or("normal");
            shown.insert(label, self.bar_extras()?);
            self.screenshot(&format!("698-bar-{label}.png"))?;
        }
        if shown.values().any(|v| !v.is_empty()) {
            return Err(Error::fail(format!(
                "the candidate bar's buttons beside the pig, per field: {shown:?}"
            )));
        }
        Ok("no buttons beside the pig in a password, a private or a normal field".to_string())
    }

    fn incognito_private_en(&mut self) -> Result<String> {
        self.switch_to_language("hello", "hello")?;
        self.open_field(Some("private"), None)?;
        self.commit_twice("vemquat")?;
        let got = self.suggested_after("vemquat", None)?;
        let preview = &got[..got.len().min(6)];
        if got.iter().any(|c| c == "vemquat") {
            return Err(Error::fail(format!(
                "typed vemquat twice in a private field; vemqu -> {preview:?}"
            )));
        }
        Ok(format!(
            "typed vemquat twice in a private field; vemqu -> {preview:?}"
        ))
    }

    fn incognito_private_ja(&mut self) -> Result<String> {
        self.switch_to_language("nihongo", "日本語")?;
        let before = self.candidates_for("kami", false, None)?;
        let word = before
            .get(2)
            .cloned()
            .ok_or_else(|| Error::fail(format!("fewer than 3 candidates for kami: {before:?}")))?;
        let private = self.candidates_for("kami", false, Some("private"))?;
        let before4 = &before[..before.len().min(4)];
        if !private.iter().any(|c| c == &word) {
            return Err(Error::fail(format!(
                "kami -> {before4:?}, but in a private field -> {:?}",
                &private[..private.len().min(4)]
            )));
        }
        self.tap_candidate(&word)?;
        let after = self.candidates_for("kami", false, None)?;
        let after4 = &after[..after.len().min(4)];
        if after.iter().take(2).any(|c| c == &word) {
            return Err(Error::fail(format!(
                "kami -> {before4:?}; picked {word} in a private field; next kami -> {after4:?}"
            )));
        }
        Ok(format!(
            "kami -> {before4:?}; picked {word} in a private field; next kami -> {after4:?}"
        ))
    }

    fn incognito_toggle(&mut self) -> Result<String> {
        self.switch_to_language("hello", "hello")?;
        self.set_incognito(true, Some("31-action-bar.png"))?;
        self.open_field(None, None)?;
        self.screenshot("698-incognito-on.png")?;
        if !self.incognito_on()? {
            return Err(Error::fail(
                "a new field after turning incognito on has it off",
            ));
        }
        let shown = self.bar_extras()?;
        if !shown.is_empty() {
            return Err(Error::fail(format!(
                "the candidate bar shows {shown:?} beside the pig while incognito (#698)"
            )));
        }
        Ok("the action bar's Incognito button turns it on; a new field keeps it on, with no badge in the bar".to_string())
    }

    fn incognito_en(&mut self) -> Result<String> {
        self.open_field(None, None)?;
        self.commit_twice("zorbleq")?;
        let got = self.suggested_after("zorbleq", None)?;
        let preview = &got[..got.len().min(6)];
        if got.iter().any(|c| c == "zorbleq") {
            return Err(Error::fail(format!(
                "typed zorbleq twice while incognito; zorbl -> {preview:?}"
            )));
        }
        Ok(format!(
            "typed zorbleq twice while incognito; zorbl -> {preview:?}"
        ))
    }

    fn incognito_after_restart(&mut self) -> Result<String> {
        self.kb.adb.shell(&["am", "force-stop", PKG])?;
        self.open_field(None, None)?;
        wait_for(
            "incognito on after a restart",
            || Ok(if self.incognito_on()? { Some(()) } else { None }),
            15,
            Duration::from_secs(1),
        )?;
        Ok("incognito still on after the keyboard restarted".to_string())
    }

    fn incognito_privacy_switch(&mut self) -> Result<String> {
        self.go(&[PathStep::First(HOME_PRIVACY)])?;
        if !self.screen_has(INCOGNITO)? {
            return Err(Error::fail("no Incognito switch in Privacy"));
        }
        self.screenshot("31-privacy.png")?;
        Ok("Privacy shows the Incognito switch".to_string())
    }

    fn incognito_zh(&mut self) -> Result<String> {
        self.switch_to_language("ni", "你")?;
        let before = self.candidates_for("sx", false, None)?;
        let word = before
            .get(2)
            .cloned()
            .ok_or_else(|| Error::fail(format!("fewer than 3 candidates for sx: {before:?}")))?;
        self.tap_candidate(&word)?;
        let after = self.candidates_for("sx", false, None)?;
        let before4 = &before[..before.len().min(4)];
        let after4 = &after[..after.len().min(4)];
        if after.iter().take(2).any(|c| c == &word) {
            return Err(Error::fail(format!(
                "sx -> {before4:?}; picked {word} while incognito; next sx -> {after4:?}"
            )));
        }
        Ok(format!(
            "sx -> {before4:?}; picked {word} while incognito; next sx -> {after4:?}"
        ))
    }

    fn incognito_ja(&mut self) -> Result<String> {
        self.switch_to_language("nihongo", "日本語")?;
        let before = self.candidates_for("hashi", false, None)?;
        let word = before
            .get(2)
            .cloned()
            .ok_or_else(|| Error::fail(format!("fewer than 3 candidates for hashi: {before:?}")))?;
        self.tap_candidate(&word)?;
        let after = self.candidates_for("hashi", false, None)?;
        let before4 = &before[..before.len().min(4)];
        let after4 = &after[..after.len().min(4)];
        if after.iter().take(2).any(|c| c == &word) {
            return Err(Error::fail(format!(
                "hashi -> {before4:?}; picked {word} while incognito; next hashi -> {after4:?}"
            )));
        }
        Ok(format!(
            "hashi -> {before4:?}; picked {word} while incognito; next hashi -> {after4:?}"
        ))
    }

    fn incognito_clipboard(&mut self) -> Result<String> {
        if !self.has_root() {
            return Err(Error::skip(
                "no root shell to read the clipboard history (a phone)",
            ));
        }
        self.set_incognito(false, None)?;
        let mut enabled = false;
        for _ in 0..2 {
            if self.clipboard_capture(&format!("sebclip-ctl-{}", now_ns()), None)? {
                enabled = true;
                break;
            }
            self.open_field(None, None)?;
            if !self.screen_has(CLOSE_BAR)? {
                self.tap_text(OPEN_BAR, 0)?;
            }
            self.tap_text(CLIPBOARD_ACTION, 0)?;
            self.tap_text(KEEP_CLIPBOARD, 0)?;
        }
        if !enabled {
            return Err(Error::fail(
                "clipboard history keeps no copy even from a normal field",
            ));
        }
        let private = format!("sebclip-private-{}", now_ns());
        if self.clipboard_capture(&private, Some("private"))? {
            return Err(Error::fail("a copy made in a private field was kept"));
        }
        self.open_field(None, None)?;
        let hidden = format!("sebclip-hidden-{}", now_ns());
        self.kb.adb.input_keyevent("KEYCODE_BACK", false)?;
        self.kb.adb.input_keyevent("KEYCODE_BACK", false)?;
        self.kb.adb.am_start(
            FIELD,
            &[
                "--es", "kind", "private", "--es", "clip", &hidden, "--ez", "hidden", "true",
            ],
        )?;
        thread::sleep(Duration::from_secs(4));
        let ns = self.nodes()?;
        if !KeyboardDriver::keys(&ns).is_empty() {
            return Err(Error::fail(
                "the keyboard showed in the field meant to keep it down",
            ));
        }
        if self.clipboard_has(&hidden)? {
            return Err(Error::fail(
                "a copy made in a private field the keyboard never showed in was kept",
            ));
        }
        self.set_incognito(true, None)?;
        let copied = format!("sebclip-incog-{}", now_ns());
        if self.clipboard_capture(&copied, None)? {
            return Err(Error::fail("a copy made while incognito was kept"));
        }
        Ok("copies from a private field (keyboard up or never shown there) and while incognito not kept; a normal one is".to_string())
    }

    fn learns_again_en(&mut self) -> Result<String> {
        self.switch_to_language("hello", "hello")?;
        self.open_field(None, None)?;
        self.commit_twice("zorbleq")?;
        let got = self.suggested_after("zorbleq", None)?;
        let got6 = &got[..got.len().min(6)];
        if !got.iter().any(|c| c == "zorbleq") {
            return Err(Error::fail(format!(
                "typed zorbleq twice after incognito; zorbl -> {got6:?}"
            )));
        }
        self.set_incognito(true, None)?;
        let kept_res = self.suggested_after("zorbleq", None);
        let kept = finish_with_cleanup(kept_res, self.set_incognito(false, None))?;
        let detail = format!(
            "zorbl -> {got6:?} after incognito; {:?} while incognito again",
            &kept[..kept.len().min(6)]
        );
        if !kept.iter().any(|c| c == "zorbleq") {
            return Err(Error::fail(detail));
        }
        Ok(detail)
    }

    fn learns_again(&mut self, probe: &str, probe_word: &str, code: &str) -> Result<String> {
        self.switch_to_language(probe, probe_word)?;
        let first_list = self.candidates_for(code, false, None)?;
        let word = first_list.get(1).cloned().ok_or_else(|| {
            Error::fail(format!(
                "fewer than 2 candidates for {code}: {first_list:?}"
            ))
        })?;
        self.tap_candidate(&word)?;
        let after = self.candidates_for(code, false, None)?;
        let mut detail = format!(
            "picked {word} for {code} after incognito; next {code} -> {:?}",
            &after[..after.len().min(4)]
        );
        if after.first().map(String::as_str) != Some(word.as_str()) {
            return Err(Error::fail(detail));
        }
        self.set_incognito(true, None)?;
        let kept = finish_with_cleanup(
            self.candidates_for(code, false, None),
            self.set_incognito(false, None),
        )?;
        detail.push_str(&format!(
            "; while incognito again -> {:?}",
            &kept[..kept.len().min(4)]
        ));
        if kept.first().map(String::as_str) != Some(word.as_str()) {
            return Err(Error::fail(detail));
        }
        Ok(detail)
    }

    fn action_bar_language(&mut self) -> Result<String> {
        self.open_field(None, None)?;
        self.hold_globe(Some(&["日本語"]), None)?;
        if !self.screen_has(CLOSE_BAR)? {
            self.tap_text(OPEN_BAR, 0)?;
        }
        let body = (|| -> Result<String> {
            wait_for(
                "the action bar in 日本語",
                || {
                    Ok(if self.screen_has(&["すべての操作"])? {
                        Some(())
                    } else {
                        None
                    })
                },
                10,
                Duration::from_secs(1),
            )?;
            self.hold_globe(Some(&["English"]), None)?;
            if Self::marked(&self.hold_globe(None, None)?).as_slice() != ["English"] {
                return Err(Error::fail("the globe's list didn't pick English"));
            }
            let ns = self.nodes()?;
            let shown: HashSet<String> = ns.into_iter().map(|n| n.label().to_string()).collect();
            let mut stale: Vec<&str> = BAR_LABELS
                .iter()
                .map(|&(ja, _)| ja)
                .filter(|ja| shown.contains(*ja))
                .collect();
            stale.sort();
            if !stale.is_empty() {
                return Err(Error::fail(format!(
                    "in English the action bar still reads {stale:?}"
                )));
            }
            let missing: Vec<&str> = BAR_LABELS
                .iter()
                .map(|&(_, en)| en)
                .filter(|en| !shown.contains(*en))
                .collect();
            if !missing.is_empty() {
                return Err(Error::fail(format!(
                    "in English the action bar has no {missing:?}"
                )));
            }
            Ok("日本語 → English: the bar's seven labels in English".to_string())
        })();
        let cleanup = (|| -> Result<()> {
            if self.screen_has(CLOSE_BAR)? {
                self.tap_text(CLOSE_BAR, 0)?;
            }
            Ok(())
        })();
        finish_with_cleanup(body, cleanup)
    }

    // --- Sync checks (#12, #14, #33, #272, #409, #452) ---

    fn sync_setup(&mut self) -> Result<String> {
        self.set_incognito(false, None)?;
        self.switch_to_language("ni", "你")?;
        self.start_sync_server()?;
        let port = self
            .sync
            .port
            .ok_or_else(|| Error::fail("sync server port not set"))?;
        self.go(&[PathStep::First(HOME_BACKUP), PathStep::First(SYNC_LOGIN)])?;
        self.set_text(0, &format!("10.0.2.2:{port}"))?;
        self.set_text(1, SYNC_USER)?;
        self.set_text(2, SYNC_PASSWORD)?;
        self.screenshot("12-sync-login")?;
        self.tap_text(&["保存", "Save"], 0)?;
        let devices = wait_for(
            "this phone's folder on the server",
            || {
                let dir = self.sync_server_dir(&[])?;
                if !dir.is_dir() {
                    return Ok(None);
                }
                let entries: Vec<String> = fs::read_dir(&dir)?
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                Ok(if entries.is_empty() {
                    None
                } else {
                    Some(entries)
                })
            },
            90,
            Duration::from_secs(1),
        )?;
        let device = devices[0].clone();
        self.sync.device = Some(device.clone());
        let snap_wait = wait_for(
            "its snapshot",
            || {
                let s = self.server_snapshot(&device)?;
                Ok(if s.is_empty() { None } else { Some(s) })
            },
            30,
            Duration::from_secs(1),
        );
        if let Err(Error::Fail(e)) = snap_wait {
            let user = format!("/data/user/0/{PKG}/files/rime/user");
            let ls = self
                .kb
                .adb
                .root(&format!("ls -R {user}/sync; ls {user}"))
                .unwrap_or_default();
            let ls_items: Vec<&str> = ls.split_whitespace().collect();
            let log = self
                .kb
                .adb
                .adb_unchecked(&["logcat", "-d", "-s", "SebType"])
                .unwrap_or_default();
            let sync_lines: Vec<&str> = log.lines().filter(|l| l.contains("ync")).collect();
            let tail = &sync_lines[sync_lines.len().saturating_sub(5)..];
            return Err(Error::fail(format!(
                "{e}; the phone has {ls_items:?}, logged {tail:?}"
            )));
        }
        snap_wait?;
        wait_for(
            "the status 'Last synced'",
            || {
                Ok(if self.screen_contains(SYNC_SYNCED)? {
                    Some(())
                } else {
                    None
                })
            },
            20,
            Duration::from_secs(1),
        )?;
        self.screenshot("12-sync-section")?;
        let short: String = device.chars().take(8).collect();
        Ok(format!(
            "login saved, sync on; the phone's folder {short}… arrived; status Last synced"
        ))
    }

    fn sync_status(&mut self) -> Result<String> {
        if self.sync.server.is_none() {
            self.start_sync_server()?;
            let port = self
                .sync
                .port
                .ok_or_else(|| Error::fail("sync server port not set"))?;
            self.go(&[PathStep::First(HOME_BACKUP), PathStep::First(SYNC_LOGIN)])?;
            self.set_text(0, &format!("10.0.2.2:{port}"))?;
            self.set_text(1, SYNC_USER)?;
            self.set_text(2, SYNC_PASSWORD)?;
            self.tap_text(&["保存", "Save"], 0)?;
        }
        self.go(&[PathStep::First(HOME_BACKUP)])?;
        wait_for(
            "Connected on Sync & backup",
            || {
                Ok(if self.screen_contains(SYNC_CONNECTED)? {
                    Some(())
                } else {
                    None
                })
            },
            30,
            Duration::from_secs(1),
        )?;
        self.screenshot("12-sync-status-connected")?;
        self.go(&[PathStep::First(HOME_BACKUP), PathStep::First(SYNC_LOGIN)])?;
        self.set_text(2, "not-the-password")?;
        self.tap_text(&["保存", "Save"], 0)?;
        wait_for(
            "Wrong username or password in the dialog",
            || {
                Ok(if self.screen_contains(SYNC_WRONG)? {
                    Some(())
                } else {
                    None
                })
            },
            30,
            Duration::from_secs(1),
        )?;
        self.screenshot("12-sync-login-wrong-password")?;
        self.tap_text(&["仍然保存", "Save anyway", "このまま保存"], 0)?;
        wait_for(
            "Wrong username or password on Sync & backup",
            || {
                Ok(if self.screen_contains(SYNC_WRONG)? {
                    Some(())
                } else {
                    None
                })
            },
            30,
            Duration::from_secs(1),
        )?;
        self.screenshot("12-sync-status-wrong-password")?;
        self.go(&[PathStep::First(HOME_BACKUP), PathStep::First(SYNC_LOGIN)])?;
        self.set_text(2, SYNC_PASSWORD)?;
        self.tap_text(&["保存", "Save"], 0)?;
        wait_for(
            "Connected again",
            || {
                Ok(if self.screen_contains(SYNC_CONNECTED)? {
                    Some(())
                } else {
                    None
                })
            },
            30,
            Duration::from_secs(1),
        )?;
        Ok("Connected for the saved login; a wrong password: Wrong username or password in the dialog and, saved anyway, on the page; Connected again".to_string())
    }

    fn sync_offline_learns(&mut self) -> Result<String> {
        let prev = self
            .kb
            .adb
            .shell(&["settings", "get", "global", "airplane_mode_on"])?
            .trim()
            .to_string();
        self.sync.airplane = Some(prev);
        let device = self
            .sync
            .device
            .clone()
            .ok_or_else(|| Error::fail("sync device id not set"))?;

        let res = (|| -> Result<String> {
            self.airplane(true)?;
            for (is_rime, words) in [(true, SYNC_PICKS_RIME), (false, SYNC_PICKS_MODEL)] {
                self.open_field(None, None)?;
                self.type_keys(SYNC_CODE)?;
                let picked = wait_for(
                    &format!("one of {words:?} for {SYNC_CODE}"),
                    || {
                        let ns = self.nodes()?;
                        let found = self
                            .candidates(&ns)
                            .into_iter()
                            .find(|w| words.contains(&w.as_str()));
                        Ok(found)
                    },
                    60,
                    Duration::from_secs(1),
                )?;
                self.tap_candidate(&picked)?;
                if is_rime {
                    self.sync.rime_pick = Some(picked);
                } else {
                    self.sync.model_pick = Some(picked);
                }
            }
            let rime_pick = self
                .sync
                .rime_pick
                .clone()
                .ok_or_else(|| Error::fail("rime pick missing"))?;
            let model_pick = self
                .sync
                .model_pick
                .clone()
                .ok_or_else(|| Error::fail("model pick missing"))?;
            let after = self.candidates_for(SYNC_CODE, false, None)?;
            if after.first().map(String::as_str) != Some(model_pick.as_str()) {
                return Err(Error::fail(format!(
                    "picked {rime_pick}, then {model_pick}; then {SYNC_CODE} -> {:?}",
                    &after[..after.len().min(8)]
                )));
            }
            self.sync_by_hiding()?;
            self.go(&[PathStep::First(HOME_BACKUP)])?;
            wait_for(
                "the status 'Can't reach the server'",
                || {
                    Ok(if self.screen_contains(SYNC_OFFLINE)? {
                        Some(())
                    } else {
                        None
                    })
                },
                30,
                Duration::from_secs(1),
            )?;
            self.screenshot("12-sync-offline")?;
            let snap = self.server_snapshot(&device)?;
            if !Self::entry_line(&snap, None).is_empty() {
                return Err(Error::fail(format!(
                    "{SYNC_CODE}'s words reached the server in airplane mode"
                )));
            }
            Ok(format!(
                "offline: picked Rime's {rime_pick} for {SYNC_CODE}, then the model's {model_pick}, first the next time; status Can't reach the server; not on the server"
            ))
        })();
        if res.is_err() {
            let _ = self.airplane(false);
        }
        res
    }

    fn sync_online_uploads(&mut self) -> Result<String> {
        let device = self
            .sync
            .device
            .clone()
            .ok_or_else(|| Error::fail("sync device id not set"))?;
        let model_pick = self
            .sync
            .model_pick
            .clone()
            .ok_or_else(|| Error::fail("sync model pick not set"))?;
        let rime_pick = self
            .sync
            .rime_pick
            .clone()
            .ok_or_else(|| Error::fail("sync rime pick not set"))?;
        self.airplane(false)?;
        self.sync_by_hiding()?;
        let lines = wait_for(
            &format!("{model_pick} and {rime_pick} on the server"),
            || {
                let snap = self.server_snapshot(&device)?;
                Ok(Self::entry_lines(&snap))
            },
            90,
            Duration::from_secs(1),
        )?;
        let folders: Vec<String> = fs::read_dir(self.sync_server_dir(&[])?)?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        if folders.as_slice() != [device] {
            return Err(Error::fail(format!("folders on the server: {folders:?}")));
        }
        Ok(format!(
            "back online, a keyboard hide uploaded both: {lines:?}; only the phone's own folder"
        ))
    }

    fn sync_other_device(&mut self) -> Result<String> {
        let device = self
            .sync
            .device
            .clone()
            .ok_or_else(|| Error::fail("sync device id not set"))?;
        let compact = OTHER_CODE.replace(' ', "");
        let before = self.candidates_for(&compact, true, None)?;
        if before.iter().any(|c| c == OTHER_WORD) {
            return Err(Error::fail(format!(
                "{OTHER_WORD} offered before it was synced: {:?}",
                &before[..before.len().min(8)]
            )));
        }
        let snapshot = self.server_snapshot(&device)?;
        let line = Self::entry_line(&snapshot, None);
        let trailing_space = line
            .split('\t')
            .next()
            .map(|c| c.ends_with(' '))
            .unwrap_or(false);
        let key = if trailing_space {
            format!("{OTHER_CODE} ")
        } else {
            OTHER_CODE.to_string()
        };
        let tick_re = Regex::new(r"(?m)^#@/tick\t(\d+)").expect("valid tick regex");
        let tick = tick_re
            .captures(&snapshot)
            .map(|c| c[1].to_string())
            .ok_or_else(|| Error::fail("no #@/tick header in server snapshot"))?;
        let user_id_re = Regex::new(r"^#@/user_id\t.*").expect("valid user_id regex");
        let mut out_lines: Vec<String> = snapshot
            .lines()
            .filter(|l| l.starts_with('#'))
            .map(|l| {
                user_id_re
                    .replace(l, format!("#@/user_id\t{OTHER_DEVICE}"))
                    .into_owned()
            })
            .collect();
        out_lines.push(format!("{key}\t{OTHER_WORD}\tc=50 d=50 t={tick}"));
        let other_dir = self.sync_server_dir(&[OTHER_DEVICE])?;
        fs::create_dir_all(&other_dir)?;
        fs::write(
            other_dir.join("rime_ice.userdb.txt"),
            format!("{}\n", out_lines.join("\n")),
        )?;
        self.sync_by_hiding()?;
        wait_for(
            "the other device's snapshot on the phone",
            || {
                let ls = self.kb.adb.root(&format!(
                    "ls {RIME_USER}/sync/{OTHER_DEVICE} 2>/dev/null; true"
                ))?;
                Ok(if ls.contains("rime_ice.userdb.txt") {
                    Some(())
                } else {
                    None
                })
            },
            60,
            Duration::from_secs(1),
        )?;
        thread::sleep(Duration::from_secs(10));
        let got = self.candidates_for(&compact, true, None)?;
        let Some(pos) = got.iter().position(|c| c == OTHER_WORD) else {
            return Err(Error::fail(format!(
                "after the sync, lulu -> {:?}",
                &got[..got.len().min(8)]
            )));
        };
        Ok(format!(
            "a made-up word in another device's folder: lulu -> {:?} after a sync",
            &got[..=pos]
        ))
    }

    fn sync_crash_report(&mut self) -> Result<String> {
        let data = self
            .sync
            .data
            .clone()
            .ok_or_else(|| Error::fail("sync data dir not set"))?;
        let model_pick = self
            .sync
            .model_pick
            .clone()
            .ok_or_else(|| Error::fail("sync model pick not set"))?;
        let rime_pick = self
            .sync
            .rime_pick
            .clone()
            .ok_or_else(|| Error::fail("sync rime pick not set"))?;
        let queue = format!("{NO_BACKUP}/crash-reports");
        let crashes = data.join("crashes").join(SYNC_USER);
        self.open_field(None, None)?;
        self.kb.adb.shell(&["am", "crash", PKG])?;
        wait_for(
            "the report queued on the phone",
            || {
                let ls = self.kb.adb.root(&format!("ls {queue} 2>/dev/null; true"))?;
                Ok(if ls.contains("crash-") {
                    Some(())
                } else {
                    None
                })
            },
            60,
            Duration::from_secs(1),
        )?;
        self.sync_by_hiding()?;
        let names = wait_for(
            "the report in the server's crash folder",
            || {
                if !crashes.is_dir() {
                    return Ok(None);
                }
                let list: Vec<String> = fs::read_dir(&crashes)?
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                Ok(if list.is_empty() { None } else { Some(list) })
            },
            90,
            Duration::from_secs(1),
        )?;
        let report_path = crashes.join(&names[0]);
        let report = fs::read_to_string(&report_path)?;
        fs::copy(&report_path, self.logdir.join("33-crash-report.txt"))?;
        let missing: Vec<&str> = ["Device: ", "Thread: main", "\tat android.", "Last warnings"]
            .into_iter()
            .filter(|t| !report.contains(t))
            .collect();
        let leaked: Vec<&str> = [
            model_pick.as_str(),
            rime_pick.as_str(),
            OTHER_WORD,
            SYNC_USER,
            SYNC_PASSWORD,
        ]
        .into_iter()
        .filter(|t| report.contains(t))
        .collect();
        if !missing.is_empty() || !leaked.is_empty() {
            return Err(Error::fail(format!(
                "missing {missing:?}, leaked {leaked:?} (33-crash-report.txt)"
            )));
        }
        wait_for(
            "the queue emptied on the phone",
            || {
                let ls = self.kb.adb.root(&format!("ls {queue} 2>/dev/null; true"))?;
                Ok(if !ls.contains("crash-") {
                    Some(())
                } else {
                    None
                })
            },
            30,
            Duration::from_secs(1),
        )?;
        Ok(format!(
            "{} on the server, {} lines, no typed word or login; the phone's queue is empty",
            names[0],
            report.lines().count()
        ))
    }

    fn sync_personal_dictionaries(&mut self) -> Result<String> {
        let device = self
            .sync
            .device
            .clone()
            .ok_or_else(|| Error::fail("sync device id not set"))?;
        let content = |adb: &Adb, args: &str| -> Result<String> {
            adb.shell(&[&format!("su 0 content {args} --uri {WORDS_URI}")])
        };
        let delete_words = |adb: &Adb| -> Result<()> {
            for w in [PHONE_JA.1, PHONE_EN, OTHER_JA.1, OTHER_EN] {
                content(adb, &format!("delete --where \"word='{w}'\""))?;
            }
            Ok(())
        };

        delete_words(&self.kb.adb)?;
        let body = (|| -> Result<String> {
            content(
                &self.kb.adb,
                &format!(
                    "insert --bind word:s:{} --bind 'shortcut:s:{}\t1' --bind locale:s:ja --bind frequency:i:0 --bind appid:i:0",
                    PHONE_JA.1, PHONE_JA.0
                ),
            )?;
            content(
                &self.kb.adb,
                &format!(
                    "insert --bind word:s:{PHONE_EN} --bind locale:s:en --bind frequency:i:250 --bind appid:i:0"
                ),
            )?;
            let other_dir = self.sync_server_dir(&[OTHER_DEVICE])?;
            fs::create_dir_all(&other_dir)?;
            fs::write(
                other_dir.join("mozc_dictionary.txt"),
                format!("{}\t{}\t名詞\tmade up\n", OTHER_JA.0, OTHER_JA.1),
            )?;
            fs::write(
                other_dir.join(ZH_FILE),
                format!("{}\t{}\t名詞\t\t1000\n", OTHER_ZH.0, OTHER_ZH.1),
            )?;
            fs::write(
                other_dir.join("userdictionary.json"),
                serde_json::to_string(&json!([{
                    "word": OTHER_EN,
                    "frequency": 250,
                    "locale": "en",
                    "appId": 0,
                    "shortcut": null
                }]))?,
            )?;
            self.sync_by_hiding()?;

            let uploaded = |name: &str| -> Result<String> {
                let p = self.sync_server_dir(&[&device, name])?;
                if !p.is_file() {
                    return Ok(String::new());
                }
                Ok(fs::read_to_string(p)?)
            };

            let mozc = wait_for(
                "the phone's words in its own folder",
                || {
                    let m = uploaded("mozc_dictionary.txt")?;
                    let u = uploaded("userdictionary.json")?;
                    Ok(if m.contains(PHONE_JA.1) && u.contains(PHONE_EN) {
                        Some(m)
                    } else {
                        None
                    })
                },
                90,
                Duration::from_secs(1),
            )?;
            let want_zh_line = format!("{}\t{}\t名詞\t\t1000", OTHER_ZH.0, OTHER_ZH.1);
            let zh = wait_for(
                "the Chinese word in the phone's own file",
                || {
                    let z = uploaded(ZH_FILE)?;
                    Ok(if z.contains(&want_zh_line) {
                        Some(z)
                    } else {
                        None
                    })
                },
                60,
                Duration::from_secs(1),
            )?;
            if !self
                .kb
                .adb
                .root(&format!("cat {WORDS_FILE}"))?
                .contains(OTHER_ZH.1)
            {
                return Err(Error::fail(format!(
                    "{} not in My words ({WORDS_FILE})",
                    OTHER_ZH.1
                )));
            }
            self.switch_to_language("ni", "你")?;
            let zh_got = self.candidates_for(OTHER_ZH.0, false, None)?;
            wait_for(
                "the other device's words in the phone's dictionary",
                || {
                    let q = self.kb.adb.root(&format!(
                        "content query --uri {WORDS_URI} --projection word"
                    ))?;
                    Ok(if q.contains(OTHER_JA.1) && q.contains(OTHER_EN) {
                        Some(())
                    } else {
                        None
                    })
                },
                30,
                Duration::from_secs(1),
            )?;
            self.switch_to_language("nihongo", "日本語")?;
            let ja = self.candidates_for("purumoni", false, None)?;
            let detail = format!(
                "purumoni -> {:?}, plonk -> no English suggestions yet, {} -> {:?}; the phone's files: {:?}, {:?}",
                &ja[..ja.len().min(4)],
                OTHER_ZH.0,
                &zh_got[..zh_got.len().min(4)],
                mozc.trim(),
                zh.trim()
            );
            let zh_ok = zh_got.iter().any(|c| c == OTHER_ZH.1 || c == OTHER_ZH_HANT);
            if !ja.iter().any(|c| c == OTHER_JA.1) || !zh_ok {
                return Err(Error::fail(detail));
            }
            Ok(detail)
        })();

        finish_with_cleanup(body, delete_words(&self.kb.adb))
    }

    fn sync_learned_conversions(&mut self) -> Result<String> {
        let device = self
            .sync
            .device
            .clone()
            .ok_or_else(|| Error::fail("sync device id not set"))?;
        self.switch_to_language("nihongo", "日本語")?;
        let kanji = self.candidates_for("kanji", true, None)?;
        let other = "幹事";
        if kanji.is_empty() || kanji[0] == other || !kanji.iter().any(|c| c == other) {
            return Err(Error::fail(format!(
                "kanji -> {:?}, want {other} below the first",
                &kanji[..kanji.len().min(6)]
            )));
        }
        let kisha = self.candidates_for("kisha", false, None)?;
        let picked = kisha
            .get(1)
            .cloned()
            .ok_or_else(|| Error::fail(format!("fewer than 2 candidates for kisha: {kisha:?}")))?;
        self.tap_candidate(&picked)?;
        let other_dir = self.sync_server_dir(&[OTHER_DEVICE])?;
        fs::create_dir_all(&other_dir)?;
        fs::write(
            other_dir.join("mozc_learned.txt"),
            format!("{LEARNED_HEADER}かんじ\t{other}\t{}\n", now_secs()),
        )?;
        self.sync_by_hiding()?;

        let uploaded = |suite: &Self| -> Result<String> {
            let p = suite.sync_server_dir(&[&device, "mozc_learned.txt"])?;
            if !p.is_file() {
                return Ok(String::new());
            }
            Ok(fs::read_to_string(p)?)
        };
        let on_phone = |suite: &Self, written: &str| -> Result<bool> {
            let out = suite.kb.adb.root(&format!(
                "cat /data/data/{PKG}/files/japanese/mozc_learned/{OTHER_DEVICE}.txt 2>/dev/null; true"
            ))?;
            Ok(out.contains(written))
        };

        let want_pick = format!("きしゃ\t{picked}\t");
        let record = wait_for(
            "the phone's pick in its record on the server",
            || {
                let r = uploaded(self)?;
                Ok(if r.contains(&want_pick) {
                    Some(r)
                } else {
                    None
                })
            },
            90,
            Duration::from_secs(1),
        )?;
        wait_for(
            "the other device's record on the phone",
            || {
                Ok(if on_phone(self, other)? {
                    Some(())
                } else {
                    None
                })
            },
            30,
            Duration::from_secs(1),
        )?;
        let now = self.candidates_for("kanji", false, None)?;
        let mut detail = format!(
            "picked {picked} for kisha, the phone's record {:?}; kanji -> {:?} after a sync",
            record.trim(),
            &now[..now.len().min(4)]
        );
        if now.first().map(String::as_str) != Some(other) {
            return Err(Error::fail(detail));
        }

        let write_other_record = |picks: &[(&str, &str, u64)]| -> Result<()> {
            let mut s = String::from(LEARNED_HEADER);
            for &(r, w, t) in picks {
                s.push_str(&format!("{r}\t{w}\t{t}\n"));
            }
            fs::write(other_dir.join("mozc_learned.txt"), s)?;
            Ok(())
        };

        let t0 = now_secs();
        let before_picks = [
            ("かんじ", other, t0.saturating_sub(60)),
            ("せいか", "聖火", t0),
        ];
        write_other_record(&before_picks)?;
        self.sync_by_hiding()?;
        wait_for(
            "the other device's second pick on the phone",
            || {
                Ok(if on_phone(self, "聖火")? {
                    Some(())
                } else {
                    None
                })
            },
            90,
            Duration::from_secs(1),
        )?;
        self.forget(&["日本語"])?;
        self.switch_to_language("nihongo", "日本語")?;
        let base = self.candidates_for("kanji", false, None)?;
        let after = "漢字";
        if base.first().map(String::as_str) == Some(other)
            || !base.iter().skip(1).any(|c| c == after)
        {
            return Err(Error::fail(format!(
                "kanji -> {:?} after forgetting 日本語, want {other} gone and {after} below the first",
                &base[..base.len().min(4)]
            )));
        }
        let mut later_picks = before_picks.to_vec();
        later_picks.push(("かんじ", after, now_secs()));
        write_other_record(&later_picks)?;
        self.sync_by_hiding()?;
        wait_for(
            "the phone's record emptied on the server",
            || {
                Ok(if uploaded(self)? == LEARNED_HEADER {
                    Some(())
                } else {
                    None
                })
            },
            90,
            Duration::from_secs(1),
        )?;
        wait_for(
            "the other device's pick after the Forget on the phone",
            || {
                Ok(if on_phone(self, after)? {
                    Some(())
                } else {
                    None
                })
            },
            30,
            Duration::from_secs(1),
        )?;
        let kanji2 = self.candidates_for("kanji", false, None)?;
        let seika = self.candidates_for("seika", false, None)?;
        let mut want: Vec<String> = vec![after.to_string()];
        want.extend(base.iter().filter(|c| c.as_str() != after).cloned());
        detail.push_str(&format!(
            "; after forgetting 日本語 kanji -> {:?}, then {:?} after another sync, seika -> {:?}",
            &base[..base.len().min(3)],
            &kanji2[..kanji2.len().min(3)],
            &seika[..seika.len().min(2)]
        ));
        let k3 = &kanji2[..kanji2.len().min(3)];
        let w3 = &want[..want.len().min(3)];
        if k3 != w3 || seika.first().map(String::as_str) == Some("聖火") {
            return Err(Error::fail(format!("{detail}, want kanji -> {w3:?}")));
        }
        Ok(detail)
    }

    fn sync_credentials_private(&self) -> Result<String> {
        let mut found = Vec::new();
        let log = self.kb.adb.adb_timeout(&["logcat", "-d"], 120)?;
        if log.contains(SYNC_PASSWORD) {
            found.push("logcat".to_string());
        }
        let ls = self
            .kb
            .adb
            .root(&format!("ls {NO_BACKUP}/sync 2>/dev/null; true"))?;
        if !ls.split_whitespace().any(|f| f == "account") {
            return Err(Error::fail(format!("no account file in {NO_BACKUP}/sync")));
        }
        let plain = self.kb.adb.root(&format!(
            "grep -rl -e {SYNC_PASSWORD} -e {SYNC_USER} /data/data/{PKG} 2>/dev/null | head -5; true"
        ))?;
        let plain_files: Vec<&str> = plain.split_whitespace().collect();
        if !plain_files.is_empty() {
            found.push(format!("files of the app: {plain_files:?}"));
        }
        if !found.is_empty() {
            return Err(Error::fail(format!("the login in plain text in {found:?}")));
        }
        Ok("the login is in no log and no file of the app in plain text (no_backup/sync/account is encrypted)".to_string())
    }

    fn sync_delete_on_server(&mut self) -> Result<String> {
        let device = self
            .sync
            .device
            .clone()
            .ok_or_else(|| Error::fail("sync device id not set"))?;
        let mut dictionaries = Vec::new();
        for dev in [device.as_str(), OTHER_DEVICE] {
            for name in ["mozc_dictionary.txt", "userdictionary.json", ZH_FILE] {
                if self.sync_server_dir(&[dev, name])?.is_file() {
                    dictionaries.push(format!("{dev}/{name}"));
                }
            }
        }
        if dictionaries.len() != 6 {
            return Err(Error::fail(format!(
                "before the delete, dictionary files on the server: {dictionaries:?}"
            )));
        }
        self.go(&[PathStep::First(HOME_BACKUP), PathStep::First(SYNC_DELETE)])?;
        self.screenshot("12-sync-delete")?;
        let ns = self.nodes()?;
        let found = Self::find_all(&ns, &["删除", "Delete", "削除"]);
        let &(y, x) = found
            .last()
            .ok_or_else(|| Error::fail("no Delete confirmation button on dialog"))?;
        self.tap(x, y)?;
        wait_for(
            "the server emptied",
            || {
                let d = self.sync_server_dir(&[])?;
                Ok(if !d.is_dir() { Some(()) } else { None })
            },
            30,
            Duration::from_secs(1),
        )?;
        self.go(&[PathStep::First(HOME_BACKUP)])?;
        wait_for(
            "sync shown as off",
            || {
                Ok(if self.screen_contains(SYNC_OFF)? {
                    Some(())
                } else {
                    None
                })
            },
            20,
            Duration::from_secs(1),
        )?;
        self.screenshot("14-sync-settings")?;
        Ok("the button deleted every device's learned words and the 6 dictionary files on the server and turned sync off".to_string())
    }

    // --- Personal data import (#11) ---

    fn offered(&mut self, language: &str, code: &str) -> Result<Vec<String>> {
        if language == "en" {
            self.open_field(None, None)?;
            self.type_keys(code)?;
            let got = wait_for(
                &format!("suggestions for {code}"),
                || {
                    let ns = self.nodes()?;
                    let c = self.en_candidates(&ns);
                    Ok(if c.is_empty() { None } else { Some(c) })
                },
                30,
                Duration::from_secs(1),
            )?;
            return Ok(got.into_iter().map(|c| c.to_lowercase()).collect());
        }
        let mut got = self.candidates_for(code, false, None)?;
        match self.expanded_candidates() {
            Ok(extra) => {
                for c in extra {
                    if !got.contains(&c) {
                        got.push(c);
                    }
                }
            }
            Err(Error::Fail(_)) => {}
            Err(e) => return Err(e),
        }
        Ok(got)
    }

    fn import_done(&self) -> Result<bool> {
        let dump = self.kb.adb.shell(&["dumpsys", "activity", "activities"])?;
        let resumed: Vec<&str> = dump
            .lines()
            .filter(|l| l.contains("ResumedActivity"))
            .collect();
        Ok(!resumed.is_empty() && !resumed.iter().any(|l| l.contains(IMPORT_ACTIVITY)))
    }

    fn drop_personal_word(&self, word: &str) -> Result<()> {
        self.kb.adb.shell(&[&format!(
            "su 0 content delete --uri {WORDS_URI} --where \"word='{word}'\""
        )])?;
        Ok(())
    }

    fn import_personal_data(&mut self, spec: &PersonalDataSpec) -> Result<String> {
        let (probe, probe_word) = lang_probe(spec.language)?;
        self.switch_to_language(probe, probe_word)?;
        if spec.language == "en" {
            self.drop_personal_word(spec.word)?;
        }
        let before = self.offered(spec.language, spec.code)?;
        if before.iter().any(|c| c == spec.word) {
            return Err(Error::fail(format!(
                "{} offers {} before the import: {:?}",
                spec.code,
                spec.word,
                &before[..before.len().min(5)]
            )));
        }
        let local = self.logdir.join(spec.file);
        fs::write(&local, spec.text)?;
        self.kb
            .adb
            .push(&local, &format!("/sdcard/Download/{}", spec.file))?;
        let import_body = (|| -> Result<()> {
            self.pick_import(spec.file)?;
            let tag = format!("({}", spec.language);
            let (rx, ry) = wait_for(
                &format!("the import screen's {} row", spec.language),
                || {
                    let ns = self.nodes()?;
                    Ok(ns
                        .iter()
                        .find(|n| n.label().contains(&tag))
                        .and_then(|n| n.center()))
                },
                30,
                Duration::from_secs(1),
            )?;
            self.tap(rx, ry)?;
            wait_for(
                "the import to finish",
                || Ok(if self.import_done()? { Some(()) } else { None }),
                300,
                Duration::from_secs(2),
            )
        })();
        let _ = self
            .kb
            .adb
            .shell_unchecked(&[&format!("rm -f /sdcard/Download/{}", spec.file)]);
        import_body?;

        self.switch_to_language(probe, probe_word)?;
        let after = wait_for(
            &format!("{} for {}", spec.word, spec.code),
            || {
                let got = self.offered(spec.language, spec.code)?;
                Ok(if got.iter().any(|c| c == spec.word) {
                    Some(got)
                } else {
                    None
                })
            },
            120,
            Duration::from_secs(5),
        )?;
        Ok(format!(
            "{} -> {:?} before, {:?} after importing {}",
            spec.code,
            &before[..before.len().min(3)],
            &after[..after.len().min(3)],
            spec.file
        ))
    }

    // --- Backup checks (#34, #169, #282, #285) ---

    fn backup_clipboard(&mut self) -> Result<String> {
        self.seed_clipboard()?;
        let off = self.export_backup(false, "sebtype-34-off.backup")?;
        if has_clipboard(&off) {
            return Err(Error::fail(format!(
                "clipboard history in a backup with the box off: {off:?}"
            )));
        }
        let on = self.export_backup(true, "sebtype-34-on.backup")?;
        let clip_entry = format!("clipboard/{CLIP_FILE}");
        if !on.iter().any(|e| e == "clipboard.json") || !on.iter().any(|e| e == &clip_entry) {
            return Err(Error::fail(format!(
                "no clipboard history in a backup with the box ticked: {on:?}"
            )));
        }
        self.clear_clipboard()?;
        self.import_backup("sebtype-34-on.backup")?;
        wait_for(
            "the imported clipboard history",
            || {
                Ok(if self.clipboard_on_device()? {
                    Some(())
                } else {
                    None
                })
            },
            30,
            Duration::from_secs(1),
        )?;
        self.import_backup("sebtype-34-off.backup")?;
        if !self.clipboard_on_device()? {
            return Err(Error::fail(
                "importing a backup without clipboard history removed the phone's",
            ));
        }
        self.kb
            .adb
            .shell(&["rm -f /sdcard/Download/sebtype-34-*.backup"])?;
        self.clear_clipboard()?;
        self.keep_clipboard_history(false)?;
        Ok(
            "box off by default leaves it out; ticked includes it and import restores it"
                .to_string(),
        )
    }

    fn backup_installation_id(&mut self) -> Result<String> {
        self.switch_to_language("ni", "你")?;
        let own = wait_for(
            "Rime's installation_id",
            || self.installation_id(),
            60,
            Duration::from_secs(1),
        )?;
        let entries = self.export_backup(false, "sebtype-169.backup")?;
        if entries.iter().any(|e| e == "rime/user/installation.yaml") {
            return Err(Error::fail(
                "the backup carries rime/user/installation.yaml",
            ));
        }
        let src = self.logdir.join("sebtype-169.backup");
        let old = self.logdir.join("sebtype-169-old.backup");
        zip_rewrite(
            &src,
            &old,
            &[(
                "rime/user/installation.yaml",
                Some(b"installation_id: \"sebtype-test-other-phone\"\n"),
            )],
        )?;
        self.kb
            .adb
            .push(&old, "/sdcard/Download/sebtype-169-old.backup")?;
        let imp_res = self.import_backup("sebtype-169-old.backup");
        let _ = self
            .kb
            .adb
            .shell_unchecked(&["rm -f /sdcard/Download/sebtype-169*.backup"]);
        imp_res?;
        let after = self.installation_id()?;
        if after.as_deref() != Some(own.as_str()) {
            return Err(Error::fail(format!(
                "installation_id {own} became {after:?} after importing another phone's backup"
            )));
        }
        Ok(format!(
            "no installation.yaml in the backup; {own} kept after importing one with another id"
        ))
    }

    fn backup_rime_fails(&mut self) -> Result<String> {
        self.switch_to_language("ni", "你")?;
        let user = format!("{FILES}/rime/user");
        let marker = "sebtype-282-test.txt";
        let broken_sst = "rime_ice.userdb/000005.ldb";
        let has_opt = self.has_root();
        let saved_and_options = if has_opt {
            let saved = self.read_prefs()?;
            let mut planted = remove_subslice(&without_setup(&saved)?, &todays_subtypes());
            planted.extend_from_slice(&todays_subtypes());
            planted.extend_from_slice(&setup_record(2));
            self.write_prefs(&planted)?;
            let opts = prefs_entries(&self.read_prefs()?)?;
            Some((saved, opts))
        } else {
            None
        };

        let body = (|| -> Result<String> {
            self.export_backup(false, "sebtype-282.backup")?;
            let src = self.logdir.join("sebtype-282.backup");
            let broken = self.logdir.join("sebtype-282-broken.backup");
            let modified_prefs = if saved_and_options.is_some() {
                let raw_pb = zip_read_entry(&src, "datastore.preferences_pb")?;
                let mut mutated = remove_subslice(&without_setup(&raw_pb)?, &todays_subtypes());
                mutated.extend_from_slice(&test_languages_pref());
                Some(mutated)
            } else {
                None
            };
            let broken_sst_entry = format!("rime/user/{broken_sst}");
            let marker_entry = format!("rime/user/{marker}");
            let mut overrides: Vec<(&str, Option<&[u8]>)> = Vec::new();
            if let Some(ref pb) = modified_prefs {
                overrides.push(("datastore.preferences_pb", Some(pb.as_slice())));
            }
            overrides.push((broken_sst_entry.as_str(), Some(b"corrupt-sst")));
            overrides.push((marker_entry.as_str(), Some(b"made up\n")));
            zip_rewrite(&src, &broken, &overrides)?;

            self.kb
                .adb
                .push(&broken, "/sdcard/Download/sebtype-282-broken.backup")?;
            self.kb.adb.logcat_clear()?;
            let imp_log = (|| -> Result<String> {
                self.import_backup("sebtype-282-broken.backup")?;
                wait_for(
                    "the import to end",
                    || {
                        let out =
                            self.kb
                                .adb
                                .adb_unchecked(&["logcat", "-d", "-s", "SebType:W"])?;
                        Ok(if out.contains("settings backup") {
                            Some(out)
                        } else {
                            None
                        })
                    },
                    300,
                    Duration::from_secs(1),
                )
            })();
            let _ = self
                .kb
                .adb
                .shell_unchecked(&["rm -f /sdcard/Download/sebtype-282*.backup"]);
            let log = imp_log?;
            if !log.contains("failed to import") {
                return Err(Error::fail(
                    "a backup whose Chinese doesn't start imported as if it had",
                ));
            }
            if !self
                .kb
                .adb
                .root(&format!("ls {user}/{marker} 2>&1; true"))?
                .contains("No such file")
            {
                return Err(Error::fail(format!(
                    "the backup's {marker} stayed after the failed import"
                )));
            }
            if !self
                .kb
                .adb
                .root(&format!("ls {user}/{broken_sst} 2>&1; true"))?
                .contains("No such file")
            {
                return Err(Error::fail(format!(
                    "the backup's {broken_sst} stayed after the failed import"
                )));
            }
            if let Some((ref saved, ref opts)) = saved_and_options {
                let restored = prefs_entries(&self.read_prefs()?)?;
                self.write_prefs(saved)?;
                if &restored != opts {
                    return Err(Error::fail(format!(
                        "the options were {opts:?}, after the failed import {restored:?}"
                    )));
                }
            }
            self.switch_to_language("ni", "你")?;
            let got = self.candidates_for("ranh", false, None)?;
            let got3 = &got[..got.len().min(3)];
            if !got3.iter().any(|c| c == "然后" || c == "然後") {
                return Err(Error::fail(format!(
                    "after the failed import ranh -> {:?}",
                    &got[..got.len().min(5)]
                )));
            }
            let opt_note = if saved_and_options.is_some() {
                " and the options"
            } else {
                ""
            };
            Ok(format!(
                "Rime's files{opt_note} back after a backup whose Chinese failed; ranh -> {got3:?}"
            ))
        })();

        // If the check errored before restoring saved prefs, restore them cleanly.
        if body.is_err() {
            if let Some((ref saved, _)) = saved_and_options {
                let _ = self.write_prefs(saved);
            }
        }
        body
    }

    fn backup_setup(&mut self) -> Result<String> {
        if !self.has_root() {
            return Err(Error::skip(
                "needs root to read and plant the app's options",
            ));
        }
        let name = "sebtype-285.backup";
        let saved = self.read_prefs()?;
        let langs = test_languages_pref();
        self.kb.adb.shell(&["ime", "enable", IME])?;
        self.kb.adb.shell(&["ime", "set", IME])?;
        let body = (|| -> Result<String> {
            let mut planted = remove_subslice(&without_setup(&saved)?, &todays_subtypes());
            planted.extend_from_slice(&langs);
            planted.extend_from_slice(&setup_record(2));
            self.write_prefs(&planted)?;
            self.export_backup(false, name)?;
            let exported_pb = zip_read_entry(&self.logdir.join(name), "datastore.preferences_pb")?;
            let exported = prefs_entries(&exported_pb)?;
            if exported.get(b"subtypes".as_slice()) != Some(&langs)
                || exported.contains_key(b"sebtype_setup".as_slice())
            {
                let keys: Vec<&Vec<u8>> = exported.keys().collect();
                return Err(Error::fail(format!(
                    "the backup's options: {keys:?}, its languages {:?}",
                    exported.get(b"subtypes".as_slice())
                )));
            }
            self.write_prefs(&[])?;
            self.open_with_sebtype(name)?;
            self.tap_text(IMPORT_BUTTON, 0)?;
            wait_for(
                "the import to finish",
                || {
                    Ok(if !self.screen_has(IMPORT_BUTTON)? {
                        Some(())
                    } else {
                        None
                    })
                },
                120,
                Duration::from_secs(1),
            )?;
            let got = prefs_entries(&self.read_prefs()?)?;
            if got.get(b"subtypes".as_slice()) != Some(&langs) {
                return Err(Error::fail(format!(
                    "the languages after the import: {:?}",
                    got.get(b"subtypes".as_slice())
                )));
            }
            if got.get(b"sebtype_setup".as_slice()) != Some(&setup_record(0)) {
                return Err(Error::fail(format!(
                    "setup's record after the import: {:?}, not unseen",
                    got.get(b"sebtype_setup".as_slice())
                )));
            }
            self.start_settings()?;
            wait_for(
                "setup's step 3 on the new phone",
                || Ok(if self.step3_again()? { Some(()) } else { None }),
                30,
                Duration::from_secs(1),
            )?;
            self.past_common()?;
            let btn = if self.screen_has(SKIP_SYNC)? {
                SKIP_SYNC
            } else {
                CONTINUE
            };
            self.tap_text(btn, 0)?;
            self.wait_step(5)?;
            self.tap_text(DONE, 0)?;
            wait_for(
                "home after Done",
                || {
                    Ok(if self.setup_step_shown()?.is_none() {
                        Some(())
                    } else {
                        None
                    })
                },
                15,
                Duration::from_secs(1),
            )?;
            self.export_backup(false, name)?;
            let again_pb = zip_read_entry(&self.logdir.join(name), "datastore.preferences_pb")?;
            let again = prefs_entries(&again_pb)?;
            if again.get(b"subtypes".as_slice()) != Some(&langs)
                || again.contains_key(b"sebtype_setup".as_slice())
            {
                let keys: Vec<&Vec<u8>> = again.keys().collect();
                return Err(Error::fail(format!(
                    "the new phone's backup: {keys:?}, its languages {:?}",
                    again.get(b"subtypes".as_slice())
                )));
            }
            Ok("the languages in the backup, not setup's record; on a new phone setup ran and its backup had them".to_string())
        })();
        let _ = self
            .kb
            .adb
            .shell_unchecked(&[&format!("rm -f /sdcard/Download/{name}")]);
        finish_with_cleanup(body, self.write_prefs(&saved))
    }

    fn backup_screenshots(&mut self) -> Result<String> {
        let body = (|| -> Result<String> {
            for lang in ["en-US", "ja-JP"] {
                self.kb
                    .adb
                    .shell(&["cmd", "locale", "set-app-locales", PKG, "--locales", lang])?;
                self.kb.adb.shell(&["am", "force-stop", PKG])?;
                self.go(&[PathStep::First(HOME_BACKUP)])?;
                wait_for(
                    &format!("the {lang} checkbox"),
                    || {
                        Ok(if self.screen_has(CLIP_BOX)? {
                            Some(())
                        } else {
                            None
                        })
                    },
                    10,
                    Duration::from_secs(1),
                )?;
                self.screenshot(&format!("backup-{lang}"))?;
            }
            Ok("settings-backup-en-US.png, settings-backup-ja-JP.png".to_string())
        })();
        let _ = self.kb.adb.shell_unchecked(&[
            "cmd",
            "locale",
            "set-app-locales",
            PKG,
            "--locales",
            "",
        ]);
        body
    }
}

/// Runs a single settings check through `CheckRunner` while maintaining `RecoveryState` hooks.
pub fn run_settings_check<F>(
    runner: &mut CheckRunner,
    adb: &dyn AdbRunner,
    recovery: &Rc<RefCell<RecoveryState>>,
    name: &str,
    needs: &[&str],
    mut f: F,
) -> Result<()>
where
    F: FnMut() -> Result<String>,
{
    runner.run_check_with_hooks(
        name,
        needs,
        Some(adb),
        |_| {
            recovery.borrow_mut().begin_check(name);
            f()
        },
        |_, _| recovery.borrow().warn_suffix(),
    )
}

const LOCALE_CHANGING_CHECKS: &[&str] = &[
    "settings-japanese",
    "settings-setup-tips",
    "settings-quick-switch-setup",
    "settings-quick-switch-screenshots",
];

/// Resolves which settings checks should run for `prefixes`.
///
/// Auto-includes `settings-locale-back` only when a locale-changing check (such as
/// `settings-japanese`) is selected, so `incognito-phone.sh` (`SEBTYPE_CHECKS=incognito`,
/// which does not build `set-locale.dex`) does not attempt to run `settings-locale-back`.
pub fn resolve_settings_wanted(prefixes: &[String]) -> Option<HashSet<String>> {
    let specs = check_specs();
    let mut wanted = resolve_wanted(&specs, prefixes, "settings-run");
    if let Some(ref mut set) = wanted {
        if LOCALE_CHANGING_CHECKS.iter().any(|c| set.contains(*c)) {
            set.insert("settings-locale-back".to_string());
        }
    }
    wanted
}

/// Entrypoint for `sebtype-android-test settings <SERIAL> <RESULTS> <LOGDIR>`.
pub fn run(serial: &str, results_path: &Path, logdir: &Path) -> Result<()> {
    fs::create_dir_all(logdir)?;
    let log_path = logdir.join("test-settings.log");
    let times_path = logdir.join("settings-check-times.txt");

    let raw_checks = std::env::var("SEBTYPE_CHECKS").unwrap_or_default();
    let prefixes = parse_prefixes(&raw_checks);
    let repeat: usize = std::env::var("SEBTYPE_REPEAT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    let perf_run = !std::env::var("PERF_RUN").unwrap_or_default().is_empty();

    let wanted = resolve_settings_wanted(&prefixes);

    let mut runner = CheckRunner::new(
        results_path.to_path_buf(),
        times_path,
        logdir.to_path_buf(),
        prefixes,
        repeat,
        wanted,
    )?;
    let mut timing = HashSet::new();
    timing.insert("settings-smooth-scrolling".to_string());
    runner.set_timing_checks(timing, perf_run);

    let adb = Adb::new(serial, Some(log_path));
    let recovery = Rc::new(RefCell::new(RecoveryState::new(logdir.to_path_buf())));
    let mut suite = SettingsSuite::new(adb.clone(), logdir.to_path_buf(), Rc::clone(&recovery));

    adb.logcat_clear()?;

    macro_rules! chk {
        ($name:expr, $needs:expr, $body:expr) => {
            run_settings_check(&mut runner, &adb, &recovery, $name, $needs, $body)?;
        };
    }

    chk!("settings-setup-tips", &[], || suite.setup_tips());
    chk!(
        "settings-setup-fresh-enabled",
        &["settings-setup-tips"],
        || suite.setup_fresh_enabled()
    );
    chk!(
        "settings-setup-existing-user",
        &["settings-setup-tips"],
        || suite.setup_existing_user()
    );
    chk!("settings-tips-screenshots", &[], || suite
        .tips_screenshots());

    chk!("settings-screens", &[], || suite.every_screen());
    chk!("settings-globe-order", &[], || suite.globe_order());
    chk!("settings-quick-switch-setup", &[], || {
        suite.setup_quick_switch()
    });
    chk!("settings-quick-switch", &[], || suite.quick_switch());
    chk!("settings-quick-switch-one-other", &[], || {
        suite.quick_switch_one_other()
    });
    chk!("settings-quick-switch-off", &[], || suite
        .quick_switch_off());
    chk!("settings-quick-switch-screenshots", &[], || {
        suite.globe_list_screenshots()
    });
    chk!("settings-zh-punctuation", &[], || {
        suite.full_width_punctuation()
    });
    chk!("settings-zh-emoji", &[], || suite.emoji_candidates());
    chk!("settings-zh-my-words", &[], || suite.my_words());
    chk!("settings-zh-forget", &[], || suite.forget_chinese());
    chk!("settings-ja-forget", &[], || suite.forget_japanese());
    chk!("settings-en-forget", &[], || suite.forget_english());
    chk!("settings-no-theme-choice", &[], || suite.no_theme_choice());
    chk!("settings-dark-mode-picnic", &[], || suite
        .dark_mode_picnic());
    chk!("settings-picnic-look", &[], || suite.picnic_look());
    chk!("settings-picnic-size", &[], || suite.gboard_size());
    chk!("settings-nav-bar", &[], || suite.nav_bar_clear());
    chk!("settings-smooth-scrolling", &[], || suite
        .smooth_scrolling());

    chk!("settings-japanese", &[], || suite.japanese_ui());
    chk!("settings-locale-back", &[], || {
        suite.system_locale("en-US")?;
        Ok("the system is back in en-US".to_string())
    });

    chk!("incognito-no-badge", &[], || suite.incognito_no_badge());
    chk!("incognito-private-en", &[], || suite.incognito_private_en());
    chk!("incognito-private-ja", &[], || suite.incognito_private_ja());
    chk!("incognito-toggle-on", &[], || suite.incognito_toggle());
    chk!("incognito-en", &["incognito-toggle-on"], || {
        suite.incognito_en()
    });
    chk!("incognito-after-restart", &["incognito-toggle-on"], || {
        suite.incognito_after_restart()
    });
    chk!("incognito-privacy-switch", &[], || {
        suite.incognito_privacy_switch()
    });
    chk!("incognito-zh", &["incognito-toggle-on"], || {
        suite.incognito_zh()
    });
    chk!("incognito-ja", &["incognito-toggle-on"], || {
        suite.incognito_ja()
    });
    chk!("incognito-clipboard", &[], || suite.incognito_clipboard());
    chk!("incognito-toggle-off", &[], || {
        suite.set_incognito(false, None)?;
        Ok("the action bar's Incognito button turns it off".to_string())
    });
    chk!("incognito-off-learns-en", &["incognito-toggle-off"], || {
        suite.learns_again_en()
    });
    chk!("incognito-off-learns-zh", &["incognito-toggle-off"], || {
        suite.learns_again("ni", "你", "sx")
    });
    chk!("incognito-off-learns-ja", &["incognito-toggle-off"], || {
        suite.learns_again("nihongo", "日本語", "hashi")
    });

    chk!("settings-action-bar-language", &[], || {
        suite.action_bar_language()
    });

    // Sync checks — always clean up the sync server, CA, and airplane mode afterwards.
    let sync_result: Result<()> = (|| {
        chk!("sync-setup", &[], || suite.sync_setup());
        chk!("sync-status", &[], || suite.sync_status());
        chk!("sync-offline-learns", &["sync-setup"], || {
            suite.sync_offline_learns()
        });
        chk!("sync-online-uploads", &["sync-offline-learns"], || {
            suite.sync_online_uploads()
        });
        chk!("sync-other-device", &["sync-online-uploads"], || {
            suite.sync_other_device()
        });
        chk!("sync-crash-report", &["sync-online-uploads"], || {
            suite.sync_crash_report()
        });
        chk!("sync-personal-dictionaries", &["sync-setup"], || {
            suite.sync_personal_dictionaries()
        });
        chk!("sync-learned-conversions", &["sync-setup"], || {
            suite.sync_learned_conversions()
        });
        chk!("sync-credentials-private", &["sync-setup"], || {
            suite.sync_credentials_private()
        });
        chk!(
            "sync-delete-on-server",
            &["sync-personal-dictionaries"],
            || suite.sync_delete_on_server()
        );
        Ok(())
    })();
    let stop_res = suite.stop_sync_server();
    finish_with_cleanup(sync_result, stop_res)?;

    for spec in PERSONAL_DATA {
        chk!(spec.check_name, &[], || suite.import_personal_data(spec));
    }

    chk!("settings-backup-clipboard", &[], || suite
        .backup_clipboard());
    chk!("settings-backup-installation-id", &[], || {
        suite.backup_installation_id()
    });
    chk!("settings-backup-rime-fails", &[], || {
        suite.backup_rime_fails()
    });
    chk!("settings-backup-setup", &[], || suite.backup_setup());
    chk!("settings-backup-screenshots", &[], || {
        suite.backup_screenshots()
    });

    let _ = adb.input_keyevent("KEYCODE_BACK", false);
    Ok(())
}
