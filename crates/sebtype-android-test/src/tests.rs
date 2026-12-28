use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::adb::{sh_quote, Adb, Error};
use crate::checks::{
    finish_with_cleanup, format_result_line, parse_prefixes, resolve_wanted, write_result,
    CheckRunner, CheckSpec, CleanupErrors, SequentialRunner,
};
use crate::chinese::check_specs;
use crate::compare_screens;
use crate::compare_settings;
use crate::image::{
    crop_from_top_and_scale, decode_png, encode_png, encode_solid_rgb_png,
    raw_screencap_colour_share, scaled_dimensions, RgbaImage,
};
use crate::keyboard::KeyboardDriver;
use crate::settings;
use crate::ui::{
    clickable_ancestor_bounds, edit_text, find_by_label, find_by_label_or_rid, find_settings_row,
    is_checked_in_subtree, is_row_checked, parse_uiautomator_xml, unescape_xml, Bounds,
};
use crate::update::ReleaseServer;
use crate::{run_cli, USAGE};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "sebtype-android-test-{tag}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

// --- 1. UIAutomator XML parser tests ---

#[test]
fn xml_parses_nested_entities_bounds_and_cjk() {
    let xml = r#"UI hierchary dumped to: /sdcard/sebtype-ui.xml
<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>
<!-- Android hierarchy dump -->
<hierarchy rotation="0">
  <node index="0" text="" resource-id="dev.sebb.sebtype:id/keyboard" class="android.widget.FrameLayout" package="dev.sebb.sebtype" content-desc="" checkable="false" checked="false" clickable="false" enabled="true" bounds="[0,1400][1080,2200]">
    <node index="0" text="Sync &amp; backup" resource-id="" class="android.widget.TextView" content-desc="" checkable="false" checked="false" clickable="true" enabled="true" bounds="[40,100][500,180]" />
    <node index="1" text="" resource-id="" class="android.widget.Button" content-desc="简体 &quot;简&quot; &apos;繁&apos;&#10;行&#x1F600;" checkable="true" checked="true" clickable="true" enabled="true" bounds="[520,100][900,180]" />
    <node index="2" text="日本語" resource-id="dev.sebb.sebtype:id/lang_ja" class="android.widget.Button" content-desc="" checkable="false" checked="false" clickable="true" enabled="true" bounds="[100,1500][300,1600]" />
    <node index="3" text="然后" resource-id="" class="android.widget.TextView" content-desc="" checkable="false" checked="false" clickable="true" enabled="true" bounds="[50,1310][190,1390]" />
    <node index="4" text="hello &lt;world&gt;" resource-id="" class="android.widget.EditText" content-desc="" checkable="false" checked="false" clickable="true" enabled="true" bounds="[0,200][1080,400]" />
  </node>
</hierarchy>"#;

    let nodes = parse_uiautomator_xml(xml).expect("valid uiautomator xml");
    assert_eq!(nodes.len(), 6);
    assert_eq!(nodes[0].resource_id, "dev.sebb.sebtype:id/keyboard");
    assert_eq!(
        nodes[0].bounds,
        Some(Bounds {
            left: 0,
            top: 1400,
            right: 1080,
            bottom: 2200
        })
    );
    assert_eq!(nodes[1].label(), "Sync & backup");
    assert!(nodes[1].clickable);
    assert!(!nodes[1].checkable);

    assert_eq!(nodes[2].text, "");
    assert_eq!(nodes[2].label(), "简体 \"简\" '繁'\n行😀");
    assert!(nodes[2].checkable);
    assert!(nodes[2].checked);

    assert_eq!(nodes[3].label(), "日本語");
    assert_eq!(nodes[3].center(), Some((200, 1550)));
    assert_eq!(edit_text(&nodes), "hello <world>");

    let found = find_by_label(&nodes, &["日本語"]).unwrap();
    assert_eq!(found.resource_id, "dev.sebb.sebtype:id/lang_ja");

    let by_rid = find_by_label_or_rid(&nodes, &["dev.sebb.sebtype:id/lang_ja", "然后"]);
    assert_eq!(by_rid.len(), 2);
}

#[test]
fn xml_settings_row_and_checked_state() {
    let xml = r#"<hierarchy>
      <node text="Autocorrect. Correct typos automatically" bounds="[40,300][700,400]" checkable="false" checked="false" />
      <node text="" bounds="[800,310][960,390]" checkable="true" checked="false" />
      <node text="z = zh" bounds="[40,500][700,600]" checkable="false" checked="false" />
      <node text="" bounds="[800,510][960,590]" checkable="true" checked="true" />
    </hierarchy>"#;

    let nodes = parse_uiautomator_xml(xml).unwrap();
    assert!(find_settings_row(&nodes, "Autocorrect").is_some());
    assert!(find_settings_row(&nodes, "z = zh").is_some());
    assert!(find_settings_row(&nodes, "Auto").is_none());
    assert_eq!(is_row_checked(&nodes, "Autocorrect"), Some(false));
    assert_eq!(is_row_checked(&nodes, "z = zh"), Some(true));
    assert_eq!(is_row_checked(&nodes, "Missing"), None);
}

#[test]
fn xml_rejects_malformed_input_and_parses_bounds() {
    assert!(parse_uiautomator_xml("no angle bracket here").is_err());
    assert!(parse_uiautomator_xml("<hierarchy><node></hierarchy>").is_err());
    assert!(parse_uiautomator_xml("<hierarchy><node text=\"unterminated></hierarchy>").is_err());
    assert!(unescape_xml("bad &unknown; entity").is_err());

    assert_eq!(
        Bounds::parse("[-12,34][560,780]"),
        Some(Bounds {
            left: -12,
            top: 34,
            right: 560,
            bottom: 780,
        })
    );
    assert_eq!(Bounds::parse("invalid"), None);
}

#[test]
fn keyboard_synthetic_letter_keys_and_candidates() {
    let dir = temp_dir("kb-geom");
    let adb = Adb::new("emu-test", None);
    let mut drv = KeyboardDriver::new(adb, dir.clone(), true);
    let frame = Bounds {
        left: 0,
        top: 1400,
        right: 1000,
        bottom: 2200,
    };
    drv.keyboard_frame = Some(frame);
    let keys_nodes = drv.letter_keys(frame);
    let k = KeyboardDriver::keys(&keys_nodes);
    assert_eq!(k.len(), 26);
    assert_eq!(k[&'q'].0, 50);
    assert_eq!(k[&'p'].0, 950);
    assert!(k[&'a'].1 > k[&'q'].1);
    assert!(k[&'z'].1 > k[&'a'].1);

    // Number row shifts letter rows downward.
    let q_y_normal = k[&'q'].1;
    drv.number_row = true;
    let q_y_numrow = KeyboardDriver::keys(&drv.letter_keys(frame))[&'q'].1;
    assert!(q_y_numrow > q_y_normal);

    // Candidates read left-to-right and exclude preparing/failure notices.
    drv.number_row = false;
    let xml = r#"<hierarchy>
      <node text="第二" class="android.widget.TextView" bounds="[250,1300][350,1380]" />
      <node text="正在准备中文…" class="android.widget.TextView" bounds="[10,1300][90,1380]" />
      <node text="第一" class="android.widget.TextView" bounds="[100,1300][200,1380]" />
      <node text="q" class="key" bounds="[50,1450][50,1550]" />
    </hierarchy>"#;
    let ns = parse_uiautomator_xml(xml).unwrap();
    assert_eq!(drv.candidates(&ns), vec!["第一", "第二"]);

    let _ = fs::remove_dir_all(dir);
}

// --- 2. Check runner, dependency resolution, and formatting tests ---

#[test]
fn check_dependency_resolution_and_filtering() {
    let specs = check_specs();
    // Empty prefixes or "chinese-run" runs everything.
    assert!(resolve_wanted(&specs, &[], "chinese-run").is_none());
    assert!(resolve_wanted(&specs, &parse_prefixes("chinese-run"), "chinese-run").is_none());

    // Prefix matching pulls in transitive `needs` and `after`.
    let wanted = resolve_wanted(&specs, &parse_prefixes("zh-hant-off"), "chinese-run").unwrap();
    assert!(wanted.contains("zh-hant-off"));
    assert!(wanted.contains("first-install")); // needs
    assert!(wanted.contains("zh-hant-on")); // after
    assert!(wanted.contains("learn-picked-word")); // after
    assert!(wanted.contains("lh-in-bar")); // transitive need of learn-picked-word
    assert!(!wanted.contains("ja-chip"));

    // Unmatched prefix returns empty set.
    let empty = resolve_wanted(&specs, &parse_prefixes("settings-only"), "chinese-run").unwrap();
    assert!(empty.is_empty());

    // Result formatting matches Python exactly.
    assert_eq!(format_result_line("PASS", "ranh", ""), "PASS ranh");
    assert_eq!(
        format_result_line("SKIP", "foo", "needs a, b"),
        "SKIP foo: needs a, b"
    );
}

#[test]
fn check_runner_skips_failed_deps_and_records_times() {
    let dir = temp_dir("checks");
    let results = dir.join("results.txt");
    let times = dir.join("check-times.txt");

    let specs = vec![
        CheckSpec {
            name: "a".into(),
            needs: vec![],
            after: vec![],
        },
        CheckSpec {
            name: "b".into(),
            needs: vec!["a".into()],
            after: vec![],
        },
        CheckSpec {
            name: "c".into(),
            needs: vec!["b".into()],
            after: vec![],
        },
    ];
    let prefixes = parse_prefixes("c");
    let wanted = resolve_wanted(&specs, &prefixes, "all");
    let mut runner = CheckRunner::new(
        results.clone(),
        times.clone(),
        dir.clone(),
        prefixes,
        2,
        wanted,
    )
    .unwrap();

    runner
        .run_check("a", &[], None, |_| Ok("ok-a".into()))
        .unwrap();
    runner
        .run_check("b", &["a"], None, |_| Err(Error::fail("boom")))
        .unwrap();
    runner
        .run_check("c", &["b"], None, |_| Ok("should not run".into()))
        .unwrap();

    let res_text = fs::read_to_string(&results).unwrap();
    let lines: Vec<&str> = res_text.lines().collect();
    assert_eq!(
        lines,
        vec!["PASS a: ok-a", "FAIL b: boom", "SKIP c: needs b",]
    );
    let times_text = fs::read_to_string(&times).unwrap();
    assert!(times_text.contains("a: "));
    assert!(times_text.contains("b: "));
    assert!(!times_text.contains("c: "));

    // SequentialRunner skips everything after the first failure.
    let seq_results = dir.join("seq-results.txt");
    let mut seq = SequentialRunner::new("update", seq_results.clone(), dir.clone());
    seq.run_check("step1", None, || Ok("done".into())).unwrap();
    seq.run_check("step2", None, || Err(Error::fail("bad")))
        .unwrap();
    seq.run_check("step3", None, || Ok("unreachable".into()))
        .unwrap();
    let seq_text = fs::read_to_string(&seq_results).unwrap();
    assert_eq!(
        seq_text.lines().collect::<Vec<_>>(),
        vec![
            "PASS update-step1: done",
            "FAIL update-step2: bad",
            "SKIP update-step3: after step2 failed",
        ]
    );

    let _ = fs::remove_dir_all(dir);
}

// --- 3. PNG crop & resize math tests ---

#[test]
fn png_crop_and_resize_math() {
    // compare-screens: max 1000 px, then * 0.5, truncated
    assert_eq!(scaled_dimensions(1080, 2400, 1000, 0.5, false), (225, 500));
    assert_eq!(scaled_dimensions(1080, 900, 1000, 0.5, false), (500, 416));
    assert_eq!(scaled_dimensions(600, 400, 1000, 0.5, false), (300, 200));

    // compare-settings: max 1000 px, rounded
    assert_eq!(scaled_dimensions(1080, 2400, 1000, 1.0, true), (450, 1000));
    assert_eq!(scaled_dimensions(800, 600, 1000, 1.0, true), (800, 600));

    // Solid RGB PNG round-trip (used by clipboard-today-image)
    let rgb_bytes = encode_solid_rgb_png(64, 48, 0xc2, 0x50, 0x6a).unwrap();
    let decoded = decode_png(&rgb_bytes).unwrap();
    assert_eq!(decoded.width, 64);
    assert_eq!(decoded.height, 48);
    assert_eq!(decoded.pixel(10, 10), [0xc2, 0x50, 0x6a, 255]);

    // Crop from top + Lanczos resize preserves color and aspect ratio.
    let tall = RgbaImage::new_solid(120, 240, 30, 140, 210, 255);
    let out = crop_from_top_and_scale(&tall, 40, 100, 1.0, true);
    assert_eq!(out.width, 60);
    assert_eq!(out.height, 100);
    let px = out.pixel(30, 50);
    assert!((px[0] as i32 - 30).abs() <= 1);
    assert!((px[1] as i32 - 140).abs() <= 1);
    assert!((px[2] as i32 - 210).abs() <= 1);
    assert_eq!(px[3], 255);

    // Negative top clamps to 0.
    let clamped = crop_from_top_and_scale(&tall, -50, 100, 1.0, true);
    assert_eq!(clamped.width, 50);
    assert_eq!(clamped.height, 100);

    // Re-encode RGBA PNG round-trip
    let encoded = encode_png(&out).unwrap();
    let redecoded = decode_png(&encoded).unwrap();
    assert_eq!(redecoded.width, 60);
    assert_eq!(redecoded.height, 100);
}

// --- 4. Update HTTP server tests ---

fn http_get(port: u16, path: &str, headers: &[(&str, &str)]) -> (String, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).unwrap();
    let split = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP header separator");
    let head = String::from_utf8_lossy(&resp[..split]).into_owned();
    let body = resp[split + 4..].to_vec();
    (head, body)
}

#[test]
fn update_release_server_lifecycle() {
    let dir = temp_dir("release-srv");
    let fake_apk = dir.join("app-debug.apk");
    let apk_payload = b"PK\x03\x04fake-sebtype-apk-bytes-1234567890";
    fs::write(&fake_apk, apk_payload).unwrap();

    let mut srv = ReleaseServer::start(&fake_apk, &dir.join("release"), 8422).unwrap();
    let port = srv.port();

    // Before release is enabled: 503 on /latest.json
    let (head503, body503) = http_get(port, "/latest.json", &[("User-Agent", "SebType")]);
    assert!(head503.starts_with("HTTP/1.1 503"), "got {head503}");
    assert!(body503.is_empty());

    // After release is enabled: 200 JSON with v9.9.9 and both assets
    srv.set_released(true);
    let (head200, body200) = http_get(port, "/latest.json", &[("User-Agent", "SebType")]);
    assert!(head200.starts_with("HTTP/1.1 200"), "got {head200}");
    let parsed: serde_json::Value = serde_json::from_slice(&body200).unwrap();
    assert_eq!(parsed["tag_name"], "v9.9.9");
    let assets = parsed["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 2);
    assert_eq!(assets[1]["name"], "SebType-9.9.9-arm64-v8a.apk");
    assert_eq!(
        assets[1]["browser_download_url"],
        "http://127.0.0.1:8422/SebType-9.9.9-arm64-v8a.apk"
    );

    // Serving APK bytes
    let (head_apk, body_apk) = http_get(port, "/SebType-9.9.9-arm64-v8a.apk", &[]);
    assert!(head_apk.starts_with("HTTP/1.1 200"), "got {head_apk}");
    assert_eq!(body_apk.as_slice(), apk_payload);

    // Unknown paths and path traversal return 404
    let (head404, _) = http_get(port, "/nope.txt", &[]);
    assert!(head404.starts_with("HTTP/1.1 404"), "got {head404}");
    let (head_trav, _) = http_get(port, "/../app-debug.apk", &[]);
    assert!(head_trav.starts_with("HTTP/1.1 404"), "got {head_trav}");

    // Recorded requests capture paths and headers
    let reqs = srv.requests();
    assert_eq!(reqs.len(), 5);
    assert_eq!(reqs[1].0, "/latest.json");
    assert_eq!(
        reqs[1].1.get("User-Agent").map(String::as_str),
        Some("SebType")
    );

    // Clean shutdown closes the listener (poll briefly in case a parallel child inherited the fd).
    srv.shutdown();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while TcpStream::connect(("127.0.0.1", port)).is_ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "listener on port {port} stayed reachable 1s after shutdown"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let _ = fs::remove_dir_all(dir);
}

// --- 5. HTML comparison page generation tests ---

#[test]
fn compare_screens_and_settings_html_generation() {
    let dir = temp_dir("html-gen");

    // compare-screens: only states with a PNG or failure appear
    fs::write(dir.join("light-en-today.png"), b"png").unwrap();
    fs::write(dir.join("light-en-new.png"), b"png").unwrap();
    let mut failed_screens = HashMap::new();
    failed_screens.insert("dark-caps-new".to_string(), "no Caps lock".to_string());
    failed_screens.insert(
        "dark-zh-new".to_string(),
        "bad <tag> & \"quote\"".to_string(),
    );

    let screens_html = compare_screens::render_html(&dir, &failed_screens);
    assert!(screens_html.contains("Today's keyboard (left) and the new one (right)"));
    assert!(screens_html.contains("<td><img src=\"light-en-today.png\"></td>"));
    assert!(screens_html.contains("<td><img src=\"light-en-new.png\"></td>"));
    assert!(screens_html.contains("<td>not taken: no Caps lock</td>"));
    assert!(screens_html.contains("<td>not taken: bad &lt;tag&gt; &amp; &quot;quote&quot;</td>"));
    assert!(!screens_html.contains("light-emoji-today.png"));

    // compare-settings: sections for each screen + wizard across light/dark
    fs::write(dir.join("home-today-light.png"), b"png").unwrap();
    fs::write(dir.join("wizard-new-dark.png"), b"png").unwrap();
    let mut failed_settings = HashMap::new();
    failed_settings.insert(
        "home-new-light".to_string(),
        "no 'About' on the screen".to_string(),
    );
    failed_settings.insert("about-new-dark".to_string(), "<script>&\"x\"".to_string());

    let settings_html = compare_settings::render_html(&dir, &failed_settings);
    assert!(settings_html.contains("<h2>home · light</h2>"));
    assert!(settings_html
        .contains("<img src=\"home-today-light.png\"><figcaption>today's app</figcaption>"));
    assert!(
        settings_html.contains("<figcaption>new: not taken: no 'About' on the screen</figcaption>")
    );
    assert!(settings_html
        .contains("<figcaption>new: not taken: &lt;script&gt;&amp;&quot;x&quot;</figcaption>"));
    assert!(
        settings_html.contains("<img src=\"wizard-new-dark.png\"><figcaption>new app</figcaption>")
    );

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn check_runner_repeat_requires_all_runs_to_pass() {
    let dir = temp_dir("repeat-pass");
    let results = dir.join("results.txt");
    let times = dir.join("times.txt");
    let mut runner = CheckRunner::new(
        results.clone(),
        times,
        dir.clone(),
        vec!["flaky".to_string()],
        2,
        None,
    )
    .unwrap();

    let mut calls = 0;
    runner
        .run_check("flaky-check", &[], None, |_| {
            calls += 1;
            if calls == 1 {
                Ok("first ok".to_string())
            } else {
                Err(Error::fail("second failed"))
            }
        })
        .unwrap();
    assert!(!runner.has_passed("flaky-check"));

    let mut ok_calls = 0;
    runner
        .run_check("flaky-ok", &[], None, |_| {
            ok_calls += 1;
            Ok(format!("ok {ok_calls}"))
        })
        .unwrap();
    assert!(runner.has_passed("flaky-ok"));

    let _ = fs::remove_dir_all(dir);
}

// --- 6. Fake adb, sh_quote, and CLI arg parsing tests ---

#[test]
fn sh_quote_escapes_safely() {
    assert_eq!(sh_quote(""), "''");
    assert_eq!(sh_quote("simple/path-1.txt"), "simple/path-1.txt");
    assert_eq!(sh_quote("a b"), "'a b'");
    assert_eq!(sh_quote("it's ok"), "'it'\"'\"'s ok'");
}

#[test]
fn cli_arg_parsing_and_help() {
    assert!(USAGE.contains("sebtype-android-test chinese"));
    assert!(USAGE.contains("sebtype-android-test settings"));
    assert!(USAGE.contains("sebtype-android-test update"));
    assert!(USAGE.contains("sebtype-android-test compare-screens"));
    assert!(USAGE.contains("sebtype-android-test compare-settings"));

    let s = |v: &[&str]| v.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();

    assert_eq!(run_cli(&[]), 2);
    assert_eq!(run_cli(&s(&["--help"])), 0);
    assert_eq!(run_cli(&s(&["unknown-sub"])), 2);
    assert_eq!(run_cli(&s(&["chinese", "only-one"])), 2);
    assert_eq!(run_cli(&s(&["settings", "only-one"])), 2);
    assert_eq!(run_cli(&s(&["update", "only-one"])), 2);
    assert_eq!(run_cli(&s(&["compare-screens", "a", "b"])), 2);
    assert_eq!(run_cli(&s(&["compare-settings", "/tmp/out"])), 2);
    assert_eq!(
        run_cli(&s(&["compare-settings", "/tmp/out", "missing-equals"])),
        2
    );
}

#[cfg(unix)]
fn write_executable_script(path: &std::path::Path, content: &str) {
    use std::os::unix::fs::PermissionsExt;

    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp).unwrap();
        f.write_all(content.as_bytes()).unwrap();
        f.flush().unwrap();
    }
    let mut perms = fs::metadata(&tmp).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&tmp, perms).unwrap();
    fs::rename(&tmp, path).unwrap();
}

#[cfg(unix)]
#[test]
fn fake_adb_command_execution_logging_and_errors() {
    use std::time::Duration;

    let dir = temp_dir("fake-adb");
    let fake_adb = dir.join("adb");
    let log_file = dir.join("adb.log");
    write_executable_script(
        &fake_adb,
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then
    serial="$2"
    shift 2
fi
case "$1" in
    echo-serial)
        echo "serial=$serial arg2=$2"
        exit 0
        ;;
    fail-me)
        echo "device offline" >&2
        exit 1
        ;;
    sleep-long)
        exec sleep 5
        ;;
    *)
        echo "unexpected: $*" >&2
        exit 2
        ;;
esac
"#,
    );

    let adb = Adb::with_bin(&fake_adb, "emulator-5554", Some(log_file.clone()));
    let out = adb.adb(&["echo-serial", "hello"]).unwrap();
    assert_eq!(out.trim(), "serial=emulator-5554 arg2=hello");

    let err = adb.adb(&["fail-me"]).unwrap_err();
    assert!(
        err.to_string().contains("device offline"),
        "unexpected error: {err}"
    );

    // Unchecked returns Ok even on non-zero exit code.
    let unchecked = adb.adb_unchecked(&["fail-me"]).unwrap();
    assert!(unchecked.is_empty());

    // Timeout terminates hung commands.
    let timed = adb.run(&["sleep-long"], Duration::from_millis(150), true);
    assert!(timed.is_err());
    assert!(timed.unwrap_err().to_string().contains("timed out"));

    let log_text = fs::read_to_string(&log_file).unwrap();
    assert!(log_text.contains("$ adb echo-serial hello"));
    assert!(log_text.contains("$ adb fail-me"));

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cleanup_failure_propagation_and_result_io_errors() {
    // Body succeeded, cleanup failed -> cleanup error propagates.
    let mut cleanup = CleanupErrors::default();
    cleanup.record::<()>(Ok(()));
    cleanup.record::<()>(Err(Error::fail("restore mode failed")));
    cleanup.record::<()>(Err(Error::fail("second cleanup error")));
    let err = finish_with_cleanup(Ok("body ok"), cleanup.into_result()).unwrap_err();
    assert_eq!(err.to_string(), "restore mode failed");

    // Body failed and cleanup also failed -> body error is preserved.
    let err2 = finish_with_cleanup::<&str>(
        Err(Error::fail("body broke")),
        Err(Error::fail("cleanup also broke")),
    )
    .unwrap_err();
    assert_eq!(err2.to_string(), "body broke");

    // End-to-end through CheckRunner: cleanup failure turns check into FAIL.
    let dir = temp_dir("cleanup-runner");
    let results = dir.join("results.txt");
    let times = dir.join("check-times.txt");
    let mut runner =
        CheckRunner::new(results.clone(), times, dir.clone(), vec![], 1, None).unwrap();
    runner
        .run_check("cleanup-fails", &[], None, |_| {
            finish_with_cleanup(
                Ok("body passed".to_string()),
                Err(Error::fail("failed to restore Standard mode")),
            )
        })
        .unwrap();
    assert!(!runner.has_passed("cleanup-fails"));
    let text = fs::read_to_string(&results).unwrap();
    assert_eq!(
        text.trim(),
        "FAIL cleanup-fails: failed to restore Standard mode"
    );

    // Writing results to an unwritable path (a directory) returns Err instead of silently dropping it.
    assert!(write_result(&dir, "PASS", "x", "").is_err());

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn check_runner_catches_panics_and_continues() {
    let dir = temp_dir("panic-recover");
    let results = dir.join("results.txt");
    let times = dir.join("check-times.txt");
    let mut runner =
        CheckRunner::new(results.clone(), times.clone(), dir.clone(), vec![], 1, None).unwrap();

    runner
        .run_check("panics", &[], None, |_| -> crate::adb::Result<String> {
            panic!("missing key in dump");
        })
        .unwrap();
    runner
        .run_check("after-panic", &[], None, |_| Ok("still runs".into()))
        .unwrap();

    assert!(!runner.has_passed("panics"));
    assert!(runner.has_passed("after-panic"));
    let lines: Vec<String> = fs::read_to_string(&results)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        lines,
        vec![
            "FAIL panics: panic: missing key in dump",
            "PASS after-panic: still runs",
        ]
    );
    let times_text = fs::read_to_string(&times).unwrap();
    assert!(times_text.contains("panics: "));
    assert!(times_text.contains("after-panic: "));

    // SequentialRunner also catches panics and skips subsequent steps.
    let seq_results = dir.join("seq-panic.txt");
    let mut seq = SequentialRunner::new("update", seq_results.clone(), dir.clone());
    seq.run_check("boom", None, || -> crate::adb::Result<String> {
        panic!("boom-msg");
    })
    .unwrap();
    seq.run_check("next", None, || Ok("nope".into())).unwrap();
    let seq_lines: Vec<String> = fs::read_to_string(&seq_results)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        seq_lines,
        vec![
            "FAIL update-boom: panic: boom-msg",
            "SKIP update-next: after boom failed",
        ]
    );

    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn compare_settings_retries_transient_ui_dump_failures() {
    use std::time::Duration;

    let dir = temp_dir("settings-retry");
    let counter = dir.join("count");
    let fake_adb = dir.join("adb");
    fs::write(&counter, "0").unwrap();
    write_executable_script(
        &fake_adb,
        &format!(
            r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
if [ "$1" = "shell" ] && [ "$2" = "uiautomator" ]; then
    n=$(cat "{cnt}")
    n=$((n + 1))
    echo "$n" > "{cnt}"
    if [ "$n" -eq 1 ]; then
        echo "ERROR: could not get idle state." >&2
        exit 1
    fi
    exit 0
fi
if [ "$1" = "shell" ] && [ "$2" = "cat" ]; then
    n=$(cat "{cnt}")
    if [ "$n" -eq 2 ]; then
        echo "no xml yet"
        exit 0
    fi
    printf '<hierarchy><node text="About" bounds="[10,20][310,120]" /></hierarchy>\n'
    exit 0
fi
exit 0
"#,
            cnt = counter.display()
        ),
    );

    let adb = Adb::with_bin(&fake_adb, "emu-retry", None);
    let bounds =
        compare_settings::wait_for_label_with_interval(&adb, "About", 5, Duration::from_millis(10))
            .expect("should recover after transient dump errors");
    assert_eq!(
        bounds,
        Bounds {
            left: 10,
            top: 20,
            right: 310,
            bottom: 120
        }
    );
    assert_eq!(fs::read_to_string(&counter).unwrap().trim(), "3");

    let _ = fs::remove_dir_all(dir);
}

// --- 7. Settings UI hierarchy, Picnic pixel share, DataStore prefs, ZIP & strings XML tests ---

#[test]
fn ui_subtree_checked_selected_and_clickable_ancestor() {
    let xml = r#"<hierarchy>
      <node text="" clickable="true" checkable="false" checked="false" bounds="[40,1200][1040,1360]">
        <node text="Continue" clickable="false" checkable="false" checked="false" bounds="[400,1240][680,1320]" />
      </node>
      <node text="" clickable="true" checkable="true" checked="true" bounds="[40,400][1040,560]">
        <node text="Include clipboard history" clickable="false" checkable="false" checked="false" bounds="[80,440][700,520]" />
      </node>
      <node text="" content-desc="日本語" class="android.widget.Button" selected="true" clickable="true" bounds="[100,1000][400,1100]" />
    </hierarchy>"#;

    let nodes = parse_uiautomator_xml(xml).unwrap();
    assert_eq!(
        clickable_ancestor_bounds(&nodes, &["Continue"]),
        Some(Bounds {
            left: 40,
            top: 1200,
            right: 1040,
            bottom: 1360,
        })
    );
    assert_eq!(
        is_checked_in_subtree(&nodes, &["Include clipboard history"]),
        Some(true)
    );
    assert_eq!(is_checked_in_subtree(&nodes, &["Missing"]), None);
    let ja = nodes.iter().find(|n| n.content_desc == "日本語").unwrap();
    assert!(ja.selected);
}

#[test]
fn raw_screencap_picnic_colour_share_and_bounds() {
    // 48x48 raw screencap: top half Picnic cloth, bottom half dark grey.
    let (w, h) = (48u32, 48u32);
    let make_raw = |header_len: usize, format: u32| -> Vec<u8> {
        let mut raw = Vec::with_capacity(header_len + (w * h * 4) as usize);
        raw.extend_from_slice(&w.to_le_bytes());
        raw.extend_from_slice(&h.to_le_bytes());
        raw.extend_from_slice(&format.to_le_bytes());
        if header_len == 16 {
            raw.extend_from_slice(&1u32.to_le_bytes()); // sRGB colorspace
        }
        for y in 0..h {
            for _ in 0..w {
                if y < 24 {
                    raw.extend_from_slice(&[0xFB, 0xE9, 0xD6, 0xFF]); // Picnic cloth
                } else {
                    raw.extend_from_slice(&[0x10, 0x10, 0x10, 0xFF]); // Dark
                }
            }
        }
        raw
    };

    // 12-byte legacy header (RGBA_8888)
    let raw12 = make_raw(12, 1);
    let full = raw_screencap_colour_share(&raw12, None, settings::PICNIC).unwrap();
    assert!((full - 0.5).abs() < 1e-6, "got {full}");

    let top_half = raw_screencap_colour_share(
        &raw12,
        Some(Bounds {
            left: 0,
            top: 0,
            right: 48,
            bottom: 24,
        }),
        settings::PICNIC,
    )
    .unwrap();
    assert!((top_half - 1.0).abs() < 1e-6, "got {top_half}");

    let bottom_half = raw_screencap_colour_share(
        &raw12,
        Some(Bounds {
            left: 0,
            top: 24,
            right: 48,
            bottom: 48,
        }),
        settings::PICNIC,
    )
    .unwrap();
    assert!((bottom_half - 0.0).abs() < 1e-6, "got {bottom_half}");

    // 16-byte Android 10+ header (RGBA_8888 and RGBX_8888)
    let raw16_rgba = make_raw(16, 1);
    let full16 = raw_screencap_colour_share(&raw16_rgba, None, settings::PICNIC).unwrap();
    assert!((full16 - 0.5).abs() < 1e-6, "got {full16}");
    let raw16_rgbx = make_raw(16, 2);
    let full16_rgbx = raw_screencap_colour_share(&raw16_rgbx, None, settings::PICNIC).unwrap();
    assert!((full16_rgbx - 0.5).abs() < 1e-6, "got {full16_rgbx}");

    // Truncated frames, unsupported pixel formats, and short headers return Err instead of panicking.
    assert!(raw_screencap_colour_share(&[0, 1, 2], None, settings::PICNIC).is_err());
    assert!(raw_screencap_colour_share(&raw12[..raw12.len() - 4], None, settings::PICNIC).is_err());
    assert!(raw_screencap_colour_share(
        &raw16_rgba[..raw16_rgba.len() - 1],
        None,
        settings::PICNIC
    )
    .is_err());
    let bad_fmt = make_raw(16, 4); // RGB_565 unsupported
    assert!(raw_screencap_colour_share(&bad_fmt, None, settings::PICNIC).is_err());
}

#[test]
fn datastore_prefs_protobuf_roundtrip_and_malformed_rejection() {
    let mut data = Vec::new();
    let langs = settings::test_languages_pref();
    let setup = settings::setup_record(2);
    data.extend_from_slice(&langs);
    data.extend_from_slice(&setup);

    let entries = settings::prefs_entries(&data).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries.get(b"subtypes".as_slice()), Some(&langs));
    assert_eq!(entries.get(b"sebtype_setup".as_slice()), Some(&setup));

    let stripped = settings::without_setup(&data).unwrap();
    assert_eq!(stripped, langs);

    // Multi-byte varint length (>= 128 bytes) round-trips cleanly.
    let long_val = vec![0x2a; 200];
    let long_entry = settings::prefs_entry(b"long_key", &long_val);
    let parsed_long = settings::prefs_entries(&long_entry).unwrap();
    assert_eq!(parsed_long.get(b"long_key".as_slice()), Some(&long_entry));

    // Malformed / truncated / bad field tags fail cleanly instead of panicking.
    assert!(settings::prefs_entries(&[0x0a, 0x20, 0x0a, 0x03]).is_err());
    assert!(settings::prefs_entries(&[0x12, 0x04, 0x0a, 0x02, b'a', b'b']).is_err()); // bad outer tag
    assert!(settings::prefs_entries(&[0x0a, 0x04, 0x12, 0x02, b'a', b'b']).is_err()); // bad key tag
    assert!(settings::prefs_entries(&[0x0a, 0x06, 0x0a, 0x01, b'k', 0x1a, 0x01, 0x00]).is_err());
    // bad value tag
}

#[test]
fn pure_rust_zip_rewrite_list_and_read() {
    let dir = temp_dir("zip-rw");
    let src = dir.join("base.backup");
    let dst = dir.join("modified.backup");

    // Create a minimal valid empty ZIP (just EOCD) then add entries via zip_rewrite.
    let mut empty_zip = Vec::new();
    empty_zip.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
    empty_zip.extend_from_slice(&[0u8; 18]);
    fs::write(&src, &empty_zip).unwrap();

    let pb = settings::test_languages_pref();
    settings::zip_rewrite(
        &src,
        &dst,
        &[
            ("datastore.preferences_pb", Some(pb.as_slice())),
            ("clipboard.json", Some(b"[]")),
        ],
    )
    .unwrap();

    let names = settings::zip_list_entries(&dst).unwrap();
    assert_eq!(names, vec!["datastore.preferences_pb", "clipboard.json"]);
    assert_eq!(
        settings::zip_read_entry(&dst, "datastore.preferences_pb").unwrap(),
        pb
    );

    // Replace one entry, remove one, and append a new one.
    let dst2 = dir.join("modified2.backup");
    settings::zip_rewrite(
        &dst,
        &dst2,
        &[
            ("clipboard.json", None),
            (
                "rime/user/installation.yaml",
                Some(b"installation_id: \"other\"\n"),
            ),
        ],
    )
    .unwrap();
    let names2 = settings::zip_list_entries(&dst2).unwrap();
    assert_eq!(
        names2,
        vec!["datastore.preferences_pb", "rime/user/installation.yaml"]
    );
    assert_eq!(
        settings::zip_read_entry(&dst2, "rime/user/installation.yaml").unwrap(),
        b"installation_id: \"other\"\n"
    );

    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn zip_rewrite_preserves_deflated_and_data_descriptor_entries() {
    use std::process::Command;

    let dir = temp_dir("zip-deflate");
    let payload_dir = dir.join("in");
    fs::create_dir_all(payload_dir.join("rime/user")).unwrap();
    let original_text = "hello deflated backup ".repeat(200);
    fs::write(payload_dir.join("datastore.preferences_pb"), &original_text).unwrap();
    fs::write(
        payload_dir.join("rime/user/keep.txt"),
        "keep-me-compressed ".repeat(100),
    )
    .unwrap();

    // Streaming `zip -q -r - .` writes DEFLATED entries with bit-3 data descriptors (like Android ZipOutputStream).
    let src = dir.join("streamed.backup");
    let out = Command::new("zip")
        .args(["-q", "-r", "-", "."])
        .current_dir(&payload_dir)
        .output()
        .expect("run zip");
    assert!(out.status.success(), "zip failed");
    fs::write(&src, &out.stdout).unwrap();

    // Reading a DEFLATED entry works.
    let read_pb = settings::zip_read_entry(&src, "datastore.preferences_pb").unwrap();
    assert_eq!(read_pb, original_text.as_bytes());

    // Rewriting replaces one entry, adds another, and copies untouched DEFLATED entry cleanly.
    let dst = dir.join("rewritten.backup");
    settings::zip_rewrite(
        &src,
        &dst,
        &[
            ("datastore.preferences_pb", Some(b"replaced-pb")),
            (
                "rime/user/installation.yaml",
                Some(b"installation_id: \"x\"\n"),
            ),
        ],
    )
    .unwrap();

    let verify = Command::new("unzip")
        .args(["-t", dst.to_str().unwrap()])
        .output()
        .expect("run unzip -t");
    assert!(
        verify.status.success(),
        "unzip -t failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    assert_eq!(
        settings::zip_read_entry(&dst, "datastore.preferences_pb").unwrap(),
        b"replaced-pb"
    );
    assert_eq!(
        settings::zip_read_entry(&dst, "rime/user/keep.txt").unwrap(),
        "keep-me-compressed ".repeat(100).as_bytes()
    );
    assert_eq!(
        settings::zip_read_entry(&dst, "rime/user/installation.yaml").unwrap(),
        b"installation_id: \"x\"\n"
    );

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn settings_english_strings_and_check_specs() {
    // Verify strings-settings.xml parser against the real Android resources.
    let res_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../android/app/src/main/res");
    let patterns = settings::english_string_patterns(
        &res_dir.join("values/strings-settings.xml"),
        &res_dir.join("values-ja/strings-settings.xml"),
    )
    .unwrap();
    assert!(patterns.len() > 50, "expected >50 English settings strings");

    let xml = r#"<hierarchy>
      <node text="Sync &amp; backup · Fuzzy Pinyin" bounds="[0,0][100,100]" />
      <node text="日本語" bounds="[0,100][100,200]" />
      <node text="中文 · 日本語 · English" bounds="[0,200][100,300]" />
    </hierarchy>"#;
    let nodes = parse_uiautomator_xml(xml).unwrap();
    let found = settings::english_on_screen(&patterns, &nodes);
    assert!(found.contains("Sync & backup"));
    assert!(found.contains("Fuzzy Pinyin"));
    assert!(!found.contains("日本語"));
    // translatable="false" subtitle must not be flagged
    assert!(!found.contains("中文 · 日本語 · English"));

    // Verify check_specs dependencies, settings-locale-back gating, and timing-check skip behavior.
    let specs = settings::check_specs();
    assert_eq!(specs.len(), 60);
    let wanted = settings::resolve_settings_wanted(&parse_prefixes("sync-other-device")).unwrap();
    assert!(wanted.contains("sync-other-device"));
    assert!(wanted.contains("sync-online-uploads"));
    assert!(wanted.contains("sync-offline-learns"));
    assert!(wanted.contains("sync-setup"));
    assert!(!wanted.contains("settings-screens"));
    assert!(!wanted.contains("settings-locale-back"));

    // Incognito-only runs (e.g. incognito-phone.sh without set-locale.dex) must NOT force settings-locale-back.
    let incog_wanted = settings::resolve_settings_wanted(&parse_prefixes("incognito")).unwrap();
    assert!(incog_wanted.contains("incognito-toggle-on"));
    assert!(!incog_wanted.contains("settings-locale-back"));

    // Locale-changing runs auto-include settings-locale-back.
    let ja_wanted =
        settings::resolve_settings_wanted(&parse_prefixes("settings-japanese")).unwrap();
    assert!(ja_wanted.contains("settings-japanese"));
    assert!(ja_wanted.contains("settings-locale-back"));
    assert!(settings::resolve_settings_wanted(&[]).is_none());

    // Timing check skipped when PERF_RUN is false and explicitly named.
    let dir = temp_dir("timing-skip");
    let results = dir.join("results.txt");
    let times = dir.join("settings-check-times.txt");
    let prefixes = parse_prefixes("settings-smooth-scrolling");
    let wanted_timing = resolve_wanted(&specs, &prefixes, "settings-run");
    let mut runner = CheckRunner::new(
        results.clone(),
        times,
        dir.clone(),
        prefixes,
        1,
        wanted_timing,
    )
    .unwrap();
    let mut timing = std::collections::HashSet::new();
    timing.insert("settings-smooth-scrolling".to_string());
    runner.set_timing_checks(timing, false);
    runner
        .run_check("settings-smooth-scrolling", &[], None, |_| {
            Ok("should not run".into())
        })
        .unwrap();
    let res_text = fs::read_to_string(&results).unwrap();
    assert_eq!(
        res_text.trim(),
        "SKIP settings-smooth-scrolling: timing check, runs only with PERF_RUN=1 (#54)"
    );
    let _ = fs::remove_dir_all(dir);
}

// --- 8. Offline tests of settings keyboard-restart recovery (#352) ---

mod settings_helpers {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::fs;
    use std::rc::Rc;
    use std::time::Duration;

    use regex::Regex;

    use super::temp_dir;
    use crate::adb::{AdbRunner, Error, Result};
    use crate::checks::CheckRunner;
    use crate::keyboard::{IME, PKG};
    use crate::settings::{logcat_time, run_settings_check, to_language_with, RecoveryState};

    const OTHER: &str = "com.android.inputmethod.latin/.LatinIME";

    struct FakeDevice {
        log: String,
        others: Vec<String>,
        away: Option<Error>,
        back: RefCell<VecDeque<bool>>,
        restores: bool,
        ime: RefCell<String>,
        calls: RefCell<Vec<Vec<String>>>,
    }

    impl FakeDevice {
        fn new() -> Self {
            Self {
                log: String::new(),
                others: vec![OTHER.to_string()],
                away: None,
                back: RefCell::new(VecDeque::new()),
                restores: true,
                ime: RefCell::new(IME.to_string()),
                calls: RefCell::new(Vec::new()),
            }
        }

        fn with_log(mut self, log: &str) -> Self {
            self.log = log.to_string();
            self
        }

        fn with_others(mut self, others: &[&str]) -> Self {
            self.others = others.iter().map(|s| (*s).to_string()).collect();
            self
        }

        fn with_away(mut self, err: Error) -> Self {
            self.away = Some(err);
            self
        }

        fn with_back(mut self, back: &[bool]) -> Self {
            self.back = RefCell::new(back.iter().copied().collect());
            self
        }

        fn with_restores(mut self, restores: bool) -> Self {
            self.restores = restores;
            self
        }

        fn ime(&self) -> String {
            self.ime.borrow().clone()
        }

        fn has_call(&self, expected: &[&str]) -> bool {
            let exp: Vec<String> = expected.iter().map(|s| (*s).to_string()).collect();
            self.calls.borrow().iter().any(|c| c == &exp)
        }

        fn count_call(&self, expected: &[&str]) -> usize {
            let exp: Vec<String> = expected.iter().map(|s| (*s).to_string()).collect();
            self.calls.borrow().iter().filter(|c| *c == &exp).count()
        }
    }

    impl AdbRunner for FakeDevice {
        fn run(&self, args: &[&str], _timeout: Duration, _check: bool) -> Result<String> {
            self.calls
                .borrow_mut()
                .push(args.iter().map(|s| (*s).to_string()).collect());
            if args.first() == Some(&"logcat") {
                return Ok(self.log.clone());
            }
            if args.len() >= 3 && args[0] == "shell" && args[1] == "ime" && args[2] == "list" {
                let mut all = vec![IME.to_string()];
                all.extend(self.others.iter().cloned());
                return Ok(all.join("\n"));
            }
            if args.len() >= 4 && args[0] == "shell" && args[1] == "ime" && args[2] == "set" {
                let target = args[3];
                if target != IME {
                    *self.ime.borrow_mut() = target.to_string();
                    if let Some(ref err) = self.away {
                        return Err(err.clone());
                    }
                } else if self.back.borrow_mut().pop_front() == Some(true) {
                    return Err(Error::fail("adb shell ime set failed"));
                } else if self.restores {
                    *self.ime.borrow_mut() = IME.to_string();
                }
                return Ok(String::new());
            }
            if args.len() >= 3 && args[0] == "shell" && args[1] == "settings" && args[2] == "get" {
                return Ok(format!("{}\n", self.ime()));
            }
            if args.len() >= 3 && args[0] == "shell" && args[1] == "am" && args[2] == "force-stop" {
                return Ok(String::new());
            }
            panic!("unexpected adb {args:?}");
        }
    }

    // --- LogcatTime (2 tests) ---

    #[test]
    fn test_device_date_to_a_time_logcat_reads() {
        assert_eq!(
            logcat_time("2026-11-18 14:46:50.059123456\r\n").unwrap(),
            "2026-11-18 14:46:50.059"
        );
    }

    #[test]
    fn test_anything_else_fails_loudly() {
        for out in [
            "1795013228",
            "2026-11-18 14:46:50.N",
            "12-31 23:59:55.123456789",
            "",
        ] {
            assert!(
                logcat_time(out).is_err(),
                "expected error for invalid logcat time {out:?}"
            );
        }
    }

    // --- RestartUnstarted (8 tests) ---

    #[test]
    fn test_android_never_started_it() {
        let dir = temp_dir("rec-never-started");
        let device =
            FakeDevice::new().with_log("11-18 I ActivityManager: Force stopping dev.sebb.sebtype");
        let mut rec = RecoveryState::new(dir.clone());
        rec.begin_check("chk");
        rec.restart_unstarted(&device, "2026-11-18 14:46:50.059")
            .unwrap();

        let names: Vec<String> = rec
            .recoveries
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["chk-recovery-1.logcat"]);
        assert_eq!(fs::read_to_string(&rec.recoveries[0]).unwrap(), device.log);
        assert!(device.has_call(&["shell", "ime", "set", OTHER]));
        assert_eq!(device.ime(), IME);

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_sebtype_started_crashed_or_hung() {
        let dir = temp_dir("rec-fault");
        for line in [
            "E AndroidRuntime: Process: dev.sebb.sebtype, PID: 123",
            "F DEBUG: pid: 1, tid: 1, name: x  >>> dev.sebb.sebtype <<<",
            "E ActivityManager: ANR in dev.sebb.sebtype",
            "I ActivityManager: Start proc 9:dev.sebb.sebtype/u0a228 for service {x}",
        ] {
            let device = FakeDevice::new().with_log(&format!("11-18 14:46:51.000 {line}"));
            let mut rec = RecoveryState::new(dir.clone());
            rec.begin_check("chk");
            let err = rec
                .restart_unstarted(&device, "2026-11-18 14:46:50.059")
                .unwrap_err();
            match err {
                Error::Fault(msg) => assert!(msg.contains(line), "msg={msg}, line={line}"),
                other => panic!("expected Error::Fault, got {other:?}"),
            }
            assert!(rec.recoveries.is_empty());
            assert!(!device.has_call(&["shell", "ime", "set", OTHER]));
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_the_field_apps_anr_isnt_sebtypes() {
        let dir = temp_dir("rec-field-anr");
        let device =
            FakeDevice::new().with_log("E ActivityManager: ANR in dev.sebb.sebtype.perffield");
        let mut rec = RecoveryState::new(dir.clone());
        rec.begin_check("chk");
        rec.restart_unstarted(&device, "2026-11-18 14:46:50.059")
            .unwrap();
        assert_eq!(rec.recoveries.len(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_no_other_keyboard() {
        let dir = temp_dir("rec-no-other");
        let device = FakeDevice::new().with_others(&[]);
        let mut rec = RecoveryState::new(dir.clone());
        rec.begin_check("chk");
        let err = rec
            .restart_unstarted(&device, "2026-11-18 14:46:50.059")
            .unwrap_err();
        let re = Regex::new(r"no other keyboard.*chk-recovery-1\.logcat").unwrap();
        match err {
            Error::Fail(msg) => assert!(re.is_match(&msg), "msg={msg}"),
            other => panic!("expected Error::Fail, got {other:?}"),
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_switch_away_times_out() {
        let dir = temp_dir("rec-away-timeout");
        let device = FakeDevice::new().with_away(Error::fault("adb timed out after 120s"));
        let mut rec = RecoveryState::new(dir.clone());
        rec.begin_check("chk");
        let err = rec
            .restart_unstarted(&device, "2026-11-18 14:46:50.059")
            .unwrap_err();
        match err {
            Error::Fault(msg) => assert!(msg.contains("timed out"), "msg={msg}"),
            other => panic!("expected Error::Fault for re-raised switch-away error, got {other:?}"),
        }
        assert_eq!(device.ime(), IME);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_switch_back_fails_once() {
        let dir = temp_dir("rec-back-once");
        let device = FakeDevice::new().with_back(&[true]);
        let mut rec = RecoveryState::new(dir.clone());
        rec.begin_check("chk");
        rec.restart_unstarted(&device, "2026-11-18 14:46:50.059")
            .unwrap();
        assert_eq!(device.ime(), IME);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_switch_back_never_applies() {
        let dir = temp_dir("rec-back-never");
        let device = FakeDevice::new().with_restores(false);
        let mut rec = RecoveryState::new(dir.clone());
        rec.begin_check("chk");
        let err = rec
            .restart_unstarted(&device, "2026-11-18 14:46:50.059")
            .unwrap_err();
        match err {
            Error::Fail(msg) => assert!(msg.contains("isn't the keyboard again"), "msg={msg}"),
            other => panic!("expected Error::Fail, got {other:?}"),
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_failed_restore_keeps_the_first_error() {
        let dir = temp_dir("rec-restore-first");
        let device = FakeDevice::new()
            .with_away(Error::fail("Command 'adb' timed out after 120 seconds"))
            .with_back(&[true, true]);
        let mut rec = RecoveryState::new(dir.clone());
        rec.begin_check("chk");
        let err = rec
            .restart_unstarted(&device, "2026-11-18 14:46:50.059")
            .unwrap_err();
        let pat = format!(
            r"switching to {}: .*timed out.*; then SebType isn't the keyboard",
            regex::escape(OTHER)
        );
        let re = Regex::new(&pat).unwrap();
        match err {
            Error::Fail(msg) => assert!(re.is_match(&msg), "msg={msg}"),
            other => panic!("expected Error::Fail, got {other:?}"),
        }
        assert_eq!(device.count_call(&["shell", "ime", "set", IME]), 2);
        let _ = fs::remove_dir_all(dir);
    }

    // --- Check (2 tests) ---

    #[test]
    fn test_a_recovery_is_a_warn_on_any_check() {
        let dir = temp_dir("rec-check-warn");
        let results = dir.join("results.txt");
        let times = dir.join("settings-check-times.txt");
        let device = FakeDevice::new();
        let recovery = Rc::new(RefCell::new(RecoveryState::new(dir.clone())));
        let mut runner =
            CheckRunner::new(results.clone(), times.clone(), dir.clone(), vec![], 1, None).unwrap();

        run_settings_check(&mut runner, &device, &recovery, "plain", &[], || {
            Ok("fine".into())
        })
        .unwrap();
        run_settings_check(&mut runner, &device, &recovery, "passing", &[], || {
            recovery
                .borrow_mut()
                .restart_unstarted(&device, "2026-11-18 14:46:50.059")?;
            Ok("fine".into())
        })
        .unwrap();
        run_settings_check(&mut runner, &device, &recovery, "failing", &[], || {
            recovery
                .borrow_mut()
                .restart_unstarted(&device, "2026-11-18 14:46:50.059")?;
            Err(Error::fail("badge never came"))
        })
        .unwrap();

        let lines: Vec<String> = fs::read_to_string(&results)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(
            lines,
            vec![
                "PASS plain: fine",
                "PASS passing: fine WARN: Android started SebType only after another keyboard and back, 1x (#352; passing-recovery-1.logcat)",
                "FAIL failing: badge never came WARN: Android started SebType only after another keyboard and back, 1x (#352; failing-recovery-2.logcat)",
            ]
        );
        assert_eq!(
            fs::read_to_string(&times).unwrap(),
            "plain: 0 s\npassing: 0 s\nfailing: 0 s\n"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_a_crash_isnt_retried_away_by_to_language() {
        let dir = temp_dir("rec-crash-no-retry");
        let results = dir.join("results.txt");
        let times = dir.join("settings-check-times.txt");
        let device = FakeDevice::new()
            .with_log("11-18 14:46:51.000 E AndroidRuntime: Process: dev.sebb.sebtype, PID: 7");
        let recovery = Rc::new(RefCell::new(RecoveryState::new(dir.clone())));
        let mut runner =
            CheckRunner::new(results.clone(), times, dir.clone(), vec![], 1, None).unwrap();

        run_settings_check(
            &mut runner,
            &device,
            &recovery,
            "settings-en-forget",
            &[],
            || {
                to_language_with(&device, "hello", "hello", || {
                    recovery
                        .borrow_mut()
                        .restart_unstarted(&device, "2026-11-18 14:46:50.059")?;
                    Ok(true)
                })?;
                Ok(String::new())
            },
        )
        .unwrap();

        let lines: Vec<String> = fs::read_to_string(&results)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(lines.len(), 1);
        let re =
            Regex::new(r"^FAIL settings-en-forget: SebType .*Process: dev\.sebb\.sebtype").unwrap();
        assert!(re.is_match(&lines[0]), "line={}", lines[0]);
        assert!(!device.has_call(&["shell", "am", "force-stop", PKG]));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_missing_key_fault_is_not_retried_into_pass() {
        let device = FakeDevice::new();
        let mut attempts = 0usize;
        let err = to_language_with(&device, "hello", "hello", || {
            attempts += 1;
            if attempts == 1 {
                return Err(Error::fault("key 'z' not on keyboard"));
            }
            Ok(true)
        })
        .unwrap_err();
        match err {
            Error::Fault(msg) => assert!(msg.contains("key 'z' not on keyboard"), "msg={msg}"),
            other => panic!("expected Error::Fault, got {other:?}"),
        }
        assert_eq!(attempts, 1, "missing-key fault must not be retried");
        assert!(!device.has_call(&["shell", "am", "force-stop", PKG]));
    }
}
