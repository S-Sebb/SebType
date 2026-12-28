use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use crate::adb::{Adb, Error, Result};
use crate::image::{crop_from_top_and_scale, decode_png, write_png};
use crate::ui::{parse_uiautomator_xml, Bounds};

pub const SCREENS: &[(&str, Option<&str>, &str)] = &[
    ("home", None, "About"),
    ("languages", Some("Languages"), "Globe order"),
    ("keyboard", Some("Keyboard"), "Popup on keypress"),
    ("privacy", Some("Privacy"), "Learn from my typing"),
    ("backup", Some("Sync & backup"), "Import settings"),
    ("about", Some("About"), "Version"),
];

pub const MODES: &[&str] = &["light", "dark"];

#[derive(Clone, Copy)]
struct SettingsApp {
    pkg: &'static str,
    ime: &'static str,
    activity: &'static str,
}

fn app_spec(name: &str) -> Result<SettingsApp> {
    match name {
        "today" => Ok(SettingsApp {
            pkg: "dev.sebb.sebtype",
            ime: "org.futo.inputmethod.latin.LatinIME",
            activity: "org.futo.inputmethod.latin.uix.settings.SettingsActivity",
        }),
        "new" => Ok(SettingsApp {
            pkg: "dev.sebb.sebtype",
            ime: "org.futo.inputmethod.latin.LatinIME",
            activity: "dev.sebb.sebtype.settings.SettingsActivity",
        }),
        other => Err(Error::fail(format!(
            "unknown app key {other:?} (expected 'today' or 'new')"
        ))),
    }
}

struct SettingsCtx<'a> {
    adb: &'a Adb,
    outdir: &'a Path,
    failed: HashMap<String, String>,
}

pub(crate) fn labels_from_adb(adb: &Adb) -> HashMap<String, Bounds> {
    let Ok(xml) = adb.uiautomator_dump(false, false) else {
        return HashMap::new();
    };
    if !xml.contains('<') {
        return HashMap::new();
    }
    let Ok(ns) = parse_uiautomator_xml(&xml) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for n in ns {
        let label = n.label();
        if !label.is_empty() {
            if let Some(b) = n.bounds {
                out.entry(label.to_string()).or_insert(b);
            }
        }
    }
    out
}

pub(crate) fn wait_for_label_with_interval(
    adb: &Adb,
    text: &str,
    attempts: usize,
    interval: Duration,
) -> Result<Bounds> {
    for _ in 0..attempts {
        if let Some(&b) = labels_from_adb(adb).get(text) {
            return Ok(b);
        }
        thread::sleep(interval);
    }
    Err(Error::fail(format!("no {text:?} on the screen")))
}

impl<'a> SettingsCtx<'a> {
    fn labels(&self) -> HashMap<String, Bounds> {
        labels_from_adb(self.adb)
    }

    fn wait_for_label(&self, text: &str) -> Result<Bounds> {
        wait_for_label_with_interval(self.adb, text, 20, Duration::from_secs(1))
    }

    fn shot(&self, name: &str) -> Result<()> {
        let raw = self.adb.screencap_exec_out()?;
        let img = decode_png(&raw)?;
        let resized = crop_from_top_and_scale(&img, 0, 1000, 1.0, true);
        write_png(&self.outdir.join(format!("{name}.png")), &resized)
    }

    fn open_settings(&self, app: SettingsApp) -> Result<()> {
        let component = format!("{}/{}", app.pkg, app.activity);
        let _ = self.adb.am_start(&component, &[]);
        thread::sleep(Duration::from_millis(1500));
        Ok(())
    }

    fn step<F>(&mut self, name: &str, f: F)
    where
        F: FnOnce(&Self) -> Result<()>,
    {
        match f(self).and_then(|()| {
            thread::sleep(Duration::from_secs(1));
            self.shot(name)
        }) {
            Ok(()) => {}
            Err(e) => {
                println!("{name}: {e}");
                self.failed.insert(name.to_string(), e.to_string());
            }
        }
    }
}

/// Generates the side-by-side HTML comparison page for `compare-settings`.
pub fn render_html(outdir: &Path, failed: &HashMap<String, String>) -> String {
    let mut screen_names: Vec<&str> = SCREENS.iter().map(|(s, _, _)| *s).collect();
    screen_names.push("wizard");

    let mut sections = String::new();
    for screen in screen_names {
        for mode in MODES {
            sections.push_str(&format!("<section><h2>{screen} · {mode}</h2><div>"));
            for app in ["today", "new"] {
                let n = format!("{screen}-{app}-{mode}");
                if let Some(err) = failed.get(&n) {
                    let err = crate::escape_html(err);
                    sections.push_str(&format!(
                        "<figure><figcaption>{app}: not taken: {err}</figcaption></figure>"
                    ));
                } else if outdir.join(format!("{n}.png")).exists() {
                    let caption = if app == "today" {
                        "today's app"
                    } else {
                        "new app"
                    };
                    sections.push_str(&format!(
                        "<figure><img src=\"{n}.png\"><figcaption>{caption}</figcaption></figure>"
                    ));
                }
            }
            sections.push_str("</div></section>");
        }
    }

    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>SebType settings: today's and new</title>\n\
<style>body{{font-family:sans-serif;background:#f6efe6;margin:24px}}section{{margin-bottom:28px}}\n\
div{{display:flex;gap:16px}}img{{width:360px;border:1px solid #c9b8a6}}h2{{font-size:16px}}\n\
figcaption{{text-align:center;font-size:13px}}</style>\n\
<h1>SebType settings: today's app (left) and the new app (right), light and dark</h1>\n\
{sections}\n"
    )
}

/// Runs settings screenshot capture. Returns `Ok(true)` if all steps succeeded, `Ok(false)` if any failed.
pub fn run(outdir: &Path, app_apks: &[(String, String)]) -> Result<bool> {
    let serial = std::env::var("ANDROID_SERIAL")
        .map_err(|_| Error::fail("ANDROID_SERIAL environment variable is not set"))?;
    fs::create_dir_all(outdir)?;
    let adb = Adb::new(serial, None);
    let mut ctx = SettingsCtx {
        adb: &adb,
        outdir,
        failed: HashMap::new(),
    };

    let run_res = (|| -> Result<()> {
        for (app_name, apk_path) in app_apks {
            let app = app_spec(app_name)?;
            let _ = ctx.adb.uninstall(app.pkg);
            let _ = ctx.adb.install(Path::new(apk_path), false);

            // Step 1 of the wizard: SebType installed but not enabled yet.
            for mode in MODES {
                let night = if *mode == "dark" { "yes" } else { "no" };
                let _ = ctx.adb.shell_unchecked(&["cmd", "uimode", "night", night]);
                let shot_name = format!("wizard-{app_name}-{mode}");
                ctx.step(&shot_name, |c| {
                    c.open_settings(app)?;
                    thread::sleep(Duration::from_secs(2));
                    Ok(())
                });
            }

            let full_ime = format!("{}/{}", app.pkg, app.ime);
            for _ in 0..15 {
                let imes = ctx.adb.shell_unchecked(&["ime", "list", "-a", "-s"])?;
                if imes.contains(&full_ime) {
                    break;
                }
                thread::sleep(Duration::from_secs(2));
            }
            let _ = ctx.adb.shell_unchecked(&["ime", "enable", &full_ime]);
            let _ = ctx.adb.shell_unchecked(&["ime", "set", &full_ime]);

            // Close the new app's wizard step 3 if Done is shown.
            ctx.open_settings(app)?;
            if let Some(&done) = ctx.labels().get("Done") {
                let (cx, cy) = done.center();
                let _ = ctx.adb.input_tap(cx, cy);
            }

            for mode in MODES {
                let night = if *mode == "dark" { "yes" } else { "no" };
                let _ = ctx.adb.shell_unchecked(&["cmd", "uimode", "night", night]);
                thread::sleep(Duration::from_secs(2));
                for &(screen, row, marker) in SCREENS {
                    let shot_name = format!("{screen}-{app_name}-{mode}");
                    ctx.step(&shot_name, |c| {
                        c.open_settings(app)?;
                        if let Some(row_label) = row {
                            let b = c.wait_for_label(row_label)?;
                            let (cx, cy) = b.center();
                            c.adb.input_tap(cx, cy)?;
                        }
                        c.wait_for_label(marker)?;
                        Ok(())
                    });
                }
            }
        }
        Ok(())
    })();

    let _ = adb.shell_unchecked(&["cmd", "uimode", "night", "no"]);
    let _ = adb.input_keyevent("KEYCODE_HOME", false);

    run_res?;

    let html = render_html(outdir, &ctx.failed);
    let index_path = outdir.join("index.html");
    fs::write(&index_path, html)?;
    println!("{}", index_path.display());
    Ok(ctx.failed.is_empty())
}
