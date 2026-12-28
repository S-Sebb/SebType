use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use crate::adb::{Adb, Error, Result};
use crate::image::{crop_from_top_and_scale, decode_png, write_png};
use crate::keyboard::{ALL_ACTIONS, FIELD};
use crate::ui::{parse_uiautomator_xml, Bounds, UiNode};

const INCOGNITO: &[&str] = &["Incognito", "无痕模式", "シークレットモード"];

pub const STATES: &[(&str, &str)] = &[
    ("en", "English"),
    ("en-words", "English: hel"),
    ("en-next", "English: hello and a space, next words"),
    ("caps", "Caps lock"),
    ("action-bar", "The action bar"),
    ("all-actions", "All Actions"),
    ("emoji", "Emoji"),
    ("emoji-search", "Emoji: searching smile"),
    ("clipboard", "Clipboard, with a copy"),
    ("clipboard-search", "Clipboard: searching seb"),
    ("edit-actions", "All Actions: Edit actions"),
    ("modes", "Keyboard modes"),
    ("one-handed", "One-handed mode"),
    ("split", "Split mode"),
    ("floating", "Floating mode"),
    ("resize", "Keyboard modes: Resize Keyboard"),
    ("quick-clip", "Text just copied, in the bar"),
    ("incognito", "Incognito on, nothing typed"),
    ("symbols", "Symbols"),
    ("long-press", "Long press on e"),
    ("zh", "中文: nihao"),
    ("zh-menu", "中文's menu with 简/繁"),
    ("ja-empty", "日本語, nothing typed"),
    ("ja", "日本語: nihongo"),
];

#[derive(Clone, Copy)]
struct AppSpec<'a> {
    name: &'a str,
    pkg: &'a str,
    ime: &'a str,
    frame_rid: &'a str,
    apk: &'a str,
}

#[derive(Clone, Copy)]
struct Keys {
    left: i32,
    top: i32,
    bottom: i32,
    w: f64,
}

impl Keys {
    fn new(b: Bounds) -> Self {
        Self {
            left: b.left,
            top: b.top,
            bottom: b.bottom,
            w: (b.right - b.left) as f64 / 10.0,
        }
    }

    fn row(&self, r: f64) -> f64 {
        self.top as f64 + (r + 0.5) * (self.bottom - self.top) as f64 / 4.0
    }

    fn letter(&self, ch: char) -> Result<(f64, f64)> {
        let rows: [(&str, f64); 3] = [("qwertyuiop", 0.5), ("asdfghjkl", 1.0), ("zxcvbnm", 2.0)];
        for (r, (letters, indent)) in rows.iter().enumerate() {
            if let Some(idx) = letters.find(ch) {
                return Ok((
                    self.left as f64 + (idx as f64 + indent) * self.w,
                    self.row(r as f64),
                ));
            }
        }
        Err(Error::fail(format!("unknown letter {ch:?}")))
    }

    fn type_letters(&self, adb: &Adb, text: &str) -> Result<()> {
        for ch in text.chars() {
            let (x, y) = self.letter(ch)?;
            adb.input_tap(x as i32, y as i32)?;
        }
        thread::sleep(Duration::from_millis(1500));
        Ok(())
    }

    fn bottom(&self, adb: &Adb, column: f64) -> Result<()> {
        let x = (self.left as f64 + column * self.w) as i32;
        let y = self.row(3.0) as i32;
        adb.input_tap(x, y)?;
        thread::sleep(Duration::from_millis(1500));
        Ok(())
    }

    fn pick(&self, ctx: &ScreenCtx<'_>, language: &str) -> Result<()> {
        let at = (
            (self.left as f64 + 3.0 * self.w) as i32,
            self.row(3.0) as i32,
        );
        ctx.adb.input_motionevent("DOWN", at.0, at.1, false)?;
        thread::sleep(Duration::from_secs(1));
        let ns = ctx.nodes()?;
        let found = ns
            .iter()
            .find(|n| {
                let l = n.label();
                l == language || (language == "中文 (拼音)" && l == "中文")
            })
            .and_then(|n| n.center());
        let to = found.unwrap_or(at);
        ctx.adb.input_motionevent("MOVE", to.0, to.1, false)?;
        ctx.adb.input_motionevent("UP", to.0, to.1, false)?;
        thread::sleep(Duration::from_secs(2));
        if found.is_none() {
            return Err(Error::fail(format!("no {language} in the globe's list")));
        }
        Ok(())
    }
}

struct ScreenCtx<'a> {
    adb: &'a Adb,
    outdir: &'a Path,
    only: &'a HashSet<String>,
    failed: HashMap<String, String>,
}

impl<'a> ScreenCtx<'a> {
    fn nodes(&self) -> Result<Vec<UiNode>> {
        let xml = self.adb.uiautomator_dump(true, false)?;
        parse_uiautomator_xml(&xml)
    }

    fn frame(&self, app: AppSpec<'_>) -> Result<Bounds> {
        let full_rid = format!("{}:id/{}", app.pkg, app.frame_rid);
        for _ in 0..30 {
            let ns = self.nodes()?;
            if let Some(b) = ns
                .iter()
                .find(|n| n.resource_id == full_rid)
                .and_then(|n| n.bounds)
            {
                return Ok(b);
            }
            thread::sleep(Duration::from_secs(1));
        }
        Err(Error::fail(format!("{}: no keyboard", app.name)))
    }

    fn tap_label(&self, labels: &[&str]) -> Result<()> {
        for _ in 0..10 {
            let ns = self.nodes()?;
            if let Some((x, y)) = ns
                .iter()
                .find(|n| labels.contains(&n.label()))
                .and_then(|n| n.center())
            {
                self.adb.input_tap(x, y)?;
                thread::sleep(Duration::from_millis(1500));
                return Ok(());
            }
            thread::sleep(Duration::from_secs(1));
        }
        let mut shown: Vec<String> = self
            .nodes()
            .unwrap_or_default()
            .into_iter()
            .map(|n| n.label().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        shown.sort();
        shown.dedup();
        shown.truncate(40);
        Err(Error::fail(format!("no {} among {shown:?}", labels[0])))
    }

    fn open_field(&self, app: AppSpec<'_>, clip: Option<&str>) -> Result<Keys> {
        let _ = self.adb.input_keyevent("KEYCODE_BACK", false);
        let _ = self.adb.input_keyevent("KEYCODE_BACK", false);
        let ime = format!("{}/{}", app.pkg, app.ime);
        let _ = self.adb.shell_unchecked(&["ime", "set", &ime]);
        let mut extra = Vec::new();
        if let Some(c) = clip {
            extra.extend_from_slice(&["--es", "clip", c]);
        }
        let _ = self.adb.am_start(FIELD, &extra);
        thread::sleep(Duration::from_secs(1));
        Ok(Keys::new(self.frame(app)?))
    }

    fn shot(&self, name: &str, top: i32) -> Result<()> {
        let raw = self.adb.screencap_exec_out()?;
        let img = decode_png(&raw)?;
        let resized = crop_from_top_and_scale(&img, top, 1000, 0.5, false);
        write_png(&self.outdir.join(format!("{name}.png")), &resized)
    }

    fn chinese_ready(&self, app: AppSpec<'_>) -> Result<Keys> {
        for _ in 0..40 {
            let k = self.open_field(app, None)?;
            k.type_letters(self.adb, "nihao")?;
            let ns = self.nodes()?;
            if ns.iter().any(|n| n.label() == "你好") {
                return Ok(k);
            }
            thread::sleep(Duration::from_secs(5));
        }
        Err(Error::fail(format!("{}: no 你好 for nihao", app.name)))
    }

    fn action_bar(&self) -> Result<()> {
        let ns = self.nodes()?;
        if !ns.iter().any(|n| ALL_ACTIONS.contains(&n.label())) {
            self.tap_label(&["Open Action Bar", "打开操作栏", "アクションバーを開く"])?;
        }
        Ok(())
    }

    fn close_action_bar(&self) -> Result<()> {
        let ns = self.nodes()?;
        if ns.iter().any(|n| ALL_ACTIONS.contains(&n.label())) {
            self.tap_label(&["Close Action Bar", "关闭操作栏", "アクションバーを閉じる"])?;
        }
        Ok(())
    }

    fn menu(&self) -> Result<()> {
        self.action_bar()?;
        self.tap_label(ALL_ACTIONS)
    }

    fn tile(&self, app: AppSpec<'_>, labels: &[&str]) -> Result<()> {
        self.open_field(app, None)?;
        self.menu()?;
        self.tap_label(labels)
    }

    fn pick_mode(&self, app: AppSpec<'_>, labels: &[&str]) -> Result<()> {
        self.tile(app, &["Keyboard Modes", "键盘模式"])?;
        self.tap_label(labels)
    }

    fn step<F>(&mut self, mode: &str, app: AppSpec<'_>, state: &str, top: i32, f: F)
    where
        F: FnOnce(&mut Self) -> Result<()>,
    {
        if !self.only.is_empty() && !self.only.contains(state) {
            return;
        }
        let key = format!("{mode}-{state}-{}", app.name);
        match f(self).and_then(|()| self.shot(&key, top)) {
            Ok(()) => {}
            Err(e) => {
                println!("{key}: {e}");
                self.failed.insert(key, e.to_string());
            }
        }
    }

    fn run_app_mode(&mut self, app: AppSpec<'_>, mode: &str) -> Result<()> {
        let mut k = self.open_field(app, None)?;

        self.step(mode, app, "en", k.top - 520, |_| Ok(()));
        self.step(mode, app, "en-words", k.top - 520, |ctx| {
            k.type_letters(ctx.adb, "hel")
        });
        self.step(mode, app, "en-next", k.top - 520, |ctx| {
            k.type_letters(ctx.adb, "lo")?;
            k.bottom(ctx.adb, 5.5)?;
            thread::sleep(Duration::from_secs(3));
            Ok(())
        });

        k = self.open_field(app, None)?;
        self.step(mode, app, "caps", k.top - 520, |ctx| {
            let x = (k.left as f64 + 0.75 * k.w) as i32;
            let y = k.row(2.0) as i32;
            let script = format!(
                "type= raw events\ncount= 1\nspeed= 1.0\nstart data >>\nTap({x},{y})\nUserWait(100)\nTap({x},{y})\n"
            );
            let local = ctx.outdir.join("caps-taps.txt");
            fs::write(&local, script)?;
            let _ = ctx
                .adb
                .push(&local, "/data/local/tmp/sebtype-caps-taps.txt");
            let _ = fs::remove_file(&local);
            let _ = ctx.adb.shell_unchecked(&[
                "monkey",
                "-f",
                "/data/local/tmp/sebtype-caps-taps.txt",
                "1",
            ]);
            let _ = ctx
                .adb
                .shell_unchecked(&["rm", "/data/local/tmp/sebtype-caps-taps.txt"]);
            thread::sleep(Duration::from_secs(1));
            Ok(())
        });

        self.step(mode, app, "action-bar", k.top - 520, |ctx| {
            ctx.open_field(app, None)?;
            ctx.action_bar()
        });
        self.step(mode, app, "all-actions", k.top - 520, |ctx| {
            ctx.open_field(app, None)?;
            ctx.menu()
        });
        self.step(mode, app, "emoji", k.top - 520, |ctx| {
            ctx.tile(app, &["Emojis", "Emoji", "表情符号"])
        });
        self.step(mode, app, "emoji-search", k.top - 1100, |ctx| {
            ctx.tile(app, &["Emojis", "Emoji", "表情符号"])?;
            ctx.tap_label(&["Search"])?;
            k.type_letters(ctx.adb, "smile")
        });

        self.step(mode, app, "clipboard", k.top - 520, |ctx| {
            ctx.tile(
                app,
                &[
                    "Clipboard Manager",
                    "Clipboard",
                    "Clipboard History",
                    "剪贴板管理器",
                ],
            )?;
            let shown: HashSet<String> = ctx
                .nodes()?
                .into_iter()
                .map(|n| n.label().to_string())
                .collect();
            if shown.contains("Clipboard history is off") {
                ctx.tap_label(&["Keep clipboard history"])?;
            } else if shown.contains("Enable Clipboard History") {
                ctx.tap_label(&["Enable Clipboard History"])?;
            }
            ctx.open_field(app, Some("sebclip-example"))?;
            thread::sleep(Duration::from_secs(3));
            ctx.tile(
                app,
                &[
                    "Clipboard Manager",
                    "Clipboard",
                    "Clipboard History",
                    "剪贴板管理器",
                ],
            )
        });

        self.step(mode, app, "clipboard-search", k.top - 1100, |ctx| {
            ctx.tile(
                app,
                &[
                    "Clipboard Manager",
                    "Clipboard",
                    "Clipboard History",
                    "剪贴板管理器",
                ],
            )?;
            ctx.tap_label(&["Search clipboard", "Search clipboard…"])?;
            k.type_letters(ctx.adb, "seb")
        });

        self.step(mode, app, "edit-actions", k.top - 520, |ctx| {
            ctx.open_field(app, None)?;
            ctx.menu()?;
            ctx.tap_label(&["Edit actions", "编辑快捷方式"])
        });
        self.step(mode, app, "modes", k.top - 520, |ctx| {
            ctx.tile(app, &["Keyboard Modes", "键盘模式"])
        });

        for (state, labels) in [
            ("one-handed", &["One Hand", "One-handed"][..]),
            ("split", &["Split"][..]),
            ("floating", &["Float", "Floating"][..]),
        ] {
            self.step(mode, app, state, k.top - 520, |ctx| {
                ctx.pick_mode(app, labels)?;
                ctx.open_field(app, None)?;
                Ok(())
            });
            if let Err(e) = self.pick_mode(app, &["Standard"]) {
                println!("{state}: back to Standard: {e}");
            }
        }

        self.step(mode, app, "resize", k.top - 520, |ctx| {
            ctx.pick_mode(app, &["Resize Keyboard"])
        });
        self.step(mode, app, "quick-clip", k.top - 520, |ctx| {
            ctx.open_field(app, Some("sebclip-quick"))?;
            thread::sleep(Duration::from_secs(3));
            Ok(())
        });

        let toggle_incognito = |ctx: &ScreenCtx<'_>| -> Result<()> {
            ctx.open_field(app, None)?;
            ctx.action_bar()?;
            ctx.tap_label(INCOGNITO)?;
            ctx.close_action_bar()
        };
        if self.only.is_empty() || self.only.contains("incognito") {
            self.step(mode, app, "incognito", k.top - 520, |ctx| {
                toggle_incognito(ctx)
            });
            if let Err(e) = toggle_incognito(self) {
                println!("incognito: back off: {e}");
            }
        }

        k = self.open_field(app, None)?;
        self.close_action_bar()?;
        self.step(mode, app, "symbols", k.top - 520, |ctx| {
            k.bottom(ctx.adb, 0.75)
        });
        k.bottom(self.adb, 0.75)?;
        let (ex, ey) = k.letter('e')?;
        let exs = (ex as i32).to_string();
        let eys = (ey as i32).to_string();
        let mut hold = self
            .adb
            .spawn(&["shell", "input", "swipe", &exs, &eys, &exs, &eys, "2500"])?;
        self.step(mode, app, "long-press", k.top - 520, |_| {
            thread::sleep(Duration::from_millis(1400));
            Ok(())
        });
        let _ = hold.wait();

        let k_zh = self.open_field(app, None)?;
        k_zh.pick(self, "中文 (拼音)")?;
        self.step(mode, app, "zh", k.top - 520, |ctx| {
            ctx.chinese_ready(app)?;
            Ok(())
        });
        self.step(mode, app, "zh-menu", k.top - 520, |ctx| {
            ctx.open_field(app, None)?;
            ctx.menu()
        });

        let k_ja = self.open_field(app, None)?;
        k_ja.pick(self, "日本語")?;
        self.step(mode, app, "ja-empty", k.top - 520, |ctx| {
            ctx.open_field(app, None)?;
            Ok(())
        });
        self.step(mode, app, "ja", k.top - 520, |ctx| {
            let kj = ctx.open_field(app, None)?;
            kj.type_letters(ctx.adb, "nihongo")?;
            thread::sleep(Duration::from_secs(2));
            Ok(())
        });

        let k_en = self.open_field(app, None)?;
        k_en.pick(self, "English")?;
        Ok(())
    }
}

/// Generates the side-by-side HTML comparison page for `compare-screens`.
pub fn render_html(outdir: &Path, failed: &HashMap<String, String>) -> String {
    let mut rows = Vec::new();
    for mode in ["light", "dark"] {
        for &(state, label) in STATES {
            let present = ["today", "new"].iter().any(|app| {
                let n = format!("{mode}-{state}-{app}");
                failed.contains_key(&n) || outdir.join(format!("{n}.png")).exists()
            });
            if !present {
                continue;
            }
            let mut row = format!("<tr><th>{label}<br><small>{mode}</small></th>");
            for app in ["today", "new"] {
                let n = format!("{mode}-{state}-{app}");
                if let Some(err) = failed.get(&n) {
                    let err = crate::escape_html(err);
                    row.push_str(&format!("<td>not taken: {err}</td>"));
                } else {
                    row.push_str(&format!("<td><img src=\"{n}.png\"></td>"));
                }
            }
            row.push_str("</tr>");
            rows.push(row);
        }
    }
    let rows_html = rows.join("\n");
    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>SebType: today's keyboard and the new one</title>\n\
<style>body{{font-family:sans-serif;background:#eee}} td,th{{padding:6px;vertical-align:top}} img{{width:100%;max-width:480px;border:1px solid #ccc}}</style>\n\
<h1>Today's keyboard (left) and the new one (right)</h1>\n\
<table><tr><th></th><th>Today (FUTO-based)</th><th>New</th></tr>\n\
{rows_html}\n\
</table>\n"
    )
}

pub fn run(today_apk: &str, new_apk: &str, field_apk: &str, outdir: &Path) -> Result<bool> {
    let serial = std::env::var("ANDROID_SERIAL")
        .map_err(|_| Error::fail("ANDROID_SERIAL environment variable is not set"))?;
    let only: HashSet<String> = std::env::var("ONLY")
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let modes_env = std::env::var("MODES").unwrap_or_else(|_| "light,dark".to_string());
    let modes: Vec<String> = modes_env
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();

    let apps = [
        AppSpec {
            name: "today",
            pkg: "dev.sebb.sebtype",
            ime: "org.futo.inputmethod.latin.LatinIME",
            frame_rid: "main_keyboard_frame",
            apk: today_apk,
        },
        AppSpec {
            name: "new",
            pkg: "dev.sebb.sebtype",
            ime: "org.futo.inputmethod.latin.LatinIME",
            frame_rid: "keyboard",
            apk: new_apk,
        },
    ];

    fs::create_dir_all(outdir)?;
    let adb = Adb::new(serial, None);
    let _ = adb.install(Path::new(field_apk), true);

    let mut ctx = ScreenCtx {
        adb: &adb,
        outdir,
        only: &only,
        failed: HashMap::new(),
    };

    let run_res = (|| -> Result<()> {
        for app in apps {
            if app.apk == "-" {
                continue;
            }
            let _ = ctx.adb.uninstall(app.pkg);
            let _ = ctx.adb.install(Path::new(app.apk), false);
            let full_ime = format!("{}/{}", app.pkg, app.ime);
            for _ in 0..15 {
                let imes = ctx.adb.shell_unchecked(&["ime", "list", "-a", "-s"])?;
                if imes.contains(&full_ime) {
                    break;
                }
                thread::sleep(Duration::from_secs(2));
            }
            let _ = ctx.adb.shell_unchecked(&["ime", "enable", &full_ime]);
            for mode in &modes {
                let night = if mode == "dark" { "yes" } else { "no" };
                let _ = ctx.adb.shell_unchecked(&["cmd", "uimode", "night", night]);
                thread::sleep(Duration::from_secs(2));
                ctx.run_app_mode(app, mode)?;
            }
        }
        Ok(())
    })();

    let _ = adb.shell_unchecked(&["cmd", "uimode", "night", "no"]);
    let _ = adb.input_keyevent("KEYCODE_BACK", false);

    run_res?;

    let html = render_html(outdir, &ctx.failed);
    let index_path = outdir.join("index.html");
    fs::write(&index_path, html)?;
    println!("{}", index_path.display());
    Ok(ctx.failed.is_empty())
}
