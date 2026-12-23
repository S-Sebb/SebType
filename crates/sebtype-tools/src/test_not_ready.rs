//! `test-not-ready.sh`'s checks, inside its nested KWin (#275, #789).
//!
//! Port of `pc/linux/test-not-ready.py` to Rust (using `zbus`, `x11rb`, `png`).

use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type as MessageType;
use zbus::zvariant::OwnedValue;
use zbus::MatchRule;

use crate::candidate_window::{capture_bgra, find_sebtype_popup, write_rgb_png};
use crate::private_sebtype::{
    control_set_language, control_state, extract_ibus_text_owned, ibus_create_context,
    ibus_focus_in, ibus_process_key_event, ibus_set_capabilities, ibus_set_cursor_location,
    IBUS_IC_IFACE, IBUS_RELEASE_MASK,
};

fn read_rgba_png(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("decode {}: {e}", path.display()))?;
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("read frame {}: {e}", path.display()))?;
    let bytes = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in bytes.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in bytes.chunks_exact(2) {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &g in bytes {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        other => {
            return Err(format!(
                "unsupported PNG color type {:?} in {}",
                other,
                path.display()
            ));
        }
    };
    Ok((info.width, info.height, rgba))
}

fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    Ok(())
}

fn drawn(rgba: &[u8]) -> bool {
    let n = rgba.len() / 4;
    if n == 0 {
        return false;
    }
    let mut sums = [0.0f64; 3];
    for px in rgba.chunks_exact(4) {
        if px[3] != 255 {
            return false;
        }
        sums[0] += px[0] as f64;
        sums[1] += px[1] as f64;
        sums[2] += px[2] as f64;
    }
    let means = [sums[0] / n as f64, sums[1] / n as f64, sums[2] / n as f64];
    let mut vars = [0.0f64; 3];
    for px in rgba.chunks_exact(4) {
        for c in 0..3 {
            let d = px[c] as f64 - means[c];
            vars[c] += d * d;
        }
    }
    let max_std = (vars[0] / n as f64)
        .sqrt()
        .max((vars[1] / n as f64).sqrt())
        .max((vars[2] / n as f64).sqrt());
    max_std > 20.0
}

pub fn run(args: &[String]) -> i32 {
    if args.len() != 1 {
        eprintln!("Usage: sebtype-tools test-not-ready <out>");
        return 2;
    }
    let out = &args[0];
    let mut failed = 0usize;
    let mut result = |name: &str, ok: bool, why: &str| {
        if !ok {
            failed += 1;
        }
        let line = format!("{} {name}: {why}", if ok { "PASS" } else { "FAIL" });
        println!("{line}");
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{out}/results.txt"))
        {
            let _ = writeln!(f, "{line}");
        }
    };

    let conn = match Connection::session() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("test-not-ready: session D-Bus: {e}");
            return 1;
        }
    };

    for _ in 0..100 {
        if control_state(&conn).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }

    let path = match ibus_create_context(&conn, "kate") {
        Ok(p) => p.to_string(),
        Err(e) => {
            eprintln!("test-not-ready: CreateInputContext: {e}");
            return 1;
        }
    };
    let typed = Arc::new(Mutex::new(Vec::<String>::new()));
    if let Ok(rule) = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(IBUS_IC_IFACE)
        .and_then(|b| b.path(path.as_str()))
        .and_then(|b| b.member("CommitText"))
        .map(|b| b.build())
    {
        if let Ok(iter) = MessageIterator::for_match_rule(rule, &conn, Some(64)) {
            let typed_bg = Arc::clone(&typed);
            thread::spawn(move || {
                for msg in iter {
                    let Ok(msg) = msg else { break };
                    if let Ok(val) = msg.body().deserialize::<OwnedValue>() {
                        if let Some(text) = extract_ibus_text_owned(val) {
                            if let Ok(mut g) = typed_bg.lock() {
                                g.push(text);
                            }
                        }
                    }
                }
            });
        }
    }

    let _ = ibus_set_capabilities(&conn, &path, (1 << 0) | (1 << 3));
    let _ = ibus_focus_in(&conn, &path);
    let _ = ibus_set_cursor_location(&conn, &path, 120, 640, 1, 20);

    let key = |sym: u32| -> bool {
        let taken = ibus_process_key_event(&conn, &path, sym, 0, 0).unwrap_or(false);
        let _ = ibus_process_key_event(&conn, &path, sym, 0, IBUS_RELEASE_MASK);
        taken
    };

    let icon = || -> String {
        control_state(&conn)
            .map(|(_, _, _, ic)| ic)
            .unwrap_or_default()
    };

    let wait_icon = |want: &str, secs: u64| -> String {
        let end = Instant::now() + Duration::from_secs(secs);
        while icon() != want && Instant::now() < end {
            thread::sleep(Duration::from_millis(100));
        }
        icon()
    };

    let shot = |name: &str| {
        let _ = Command::new("spectacle")
            .args(["-b", "-n", "-f", "-o", &format!("{out}/{name}.png")])
            .stderr(Stdio::null())
            .status();
    };

    let x11 = RustConnection::connect(None).ok();
    let popup = |name: &str| -> Option<String> {
        let (xconn, screen_num) = x11.as_ref()?;
        for _ in 0..40 {
            if let Some((w, width, _)) = find_sebtype_popup(xconn, *screen_num) {
                if width > 20 {
                    thread::sleep(Duration::from_millis(150));
                    let Some(g) = xconn.get_geometry(w).ok().and_then(|c| c.reply().ok()) else {
                        continue;
                    };
                    if let Ok(raw) = capture_bgra(xconn, w, g.width, g.height) {
                        let wu = g.width as usize;
                        let hu = g.height as usize;
                        let mut rgb = vec![0u8; wu * hu * 3];
                        for i in 0..(wu * hu) {
                            let b = raw[i * 4] as i32;
                            let gr = raw[i * 4 + 1] as i32;
                            let r = raw[i * 4 + 2] as i32;
                            let a = raw[i * 4 + 3] as i32;
                            rgb[i * 3] = (r + (255 - a)).clamp(0, 255) as u8;
                            rgb[i * 3 + 1] = (gr + (255 - a)).clamp(0, 255) as u8;
                            rgb[i * 3 + 2] = (b + (255 - a)).clamp(0, 255) as u8;
                        }
                        let _ = write_rgb_png(
                            Path::new(&format!("{out}/{name}-popup.png")),
                            g.width as u32,
                            g.height as u32,
                            &rgb,
                        );
                        return Some(format!("{} x {}", g.width, g.height));
                    }
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        None
    };

    thread::sleep(Duration::from_secs(2));
    let _ = control_set_language(&conn, "zh");
    let ready = wait_icon("sebtype-zh", 30);
    let _ = key('n' as u32);
    let _ = key('i' as u32);
    let _ = popup("zh-box");
    let _ = key(0xFF1B);
    thread::sleep(Duration::from_millis(1500));
    shot("zh");
    result("chinese-ready", ready == "sebtype-zh", &format!("key {ready}"));

    if let Ok(mut g) = typed.lock() {
        g.clear();
    }
    for k in "ni ".chars() {
        let _ = key(k as u32);
    }
    thread::sleep(Duration::from_millis(300));
    let got_typed = typed.lock().map(|g| g.clone()).unwrap_or_default();
    result(
        "chinese-types",
        got_typed == vec!["你".to_string()],
        &format!("ni + Space typed {got_typed:?}"),
    );

    let _ = control_set_language(&conn, "ja");
    thread::sleep(Duration::from_millis(1500));
    let ja = icon();
    shot("hira");
    result("japanese-ready", ja == "sebtype-hira", &format!("key {ja}"));

    let _ = control_set_language(&conn, "en");
    thread::sleep(Duration::from_millis(1500));
    let en = icon();
    shot("en");
    result("english-ready", en == "sebtype-en", &format!("key {en}"));

    match (
        read_rgba_png(Path::new(&format!("{out}/zh.png"))),
        read_rgba_png(Path::new(&format!("{out}/hira.png"))),
    ) {
        (Ok((w, h, zh_px)), Ok((hw, hh, hira_px))) if w == hw && h == hh => {
            let mut min_x = u32::MAX;
            let mut min_y = u32::MAX;
            let mut max_x = 0u32;
            let mut max_y = 0u32;
            let mut any_moved = false;
            for y in 0..h {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    let diff: i32 = (0..4)
                        .map(|c| (zh_px[i + c] as i32 - hira_px[i + c] as i32).abs())
                        .sum();
                    if diff > 30 {
                        any_moved = true;
                        min_x = min_x.min(x);
                        min_y = min_y.min(y);
                        max_x = max_x.max(x);
                        max_y = max_y.max(y);
                    }
                }
            }
            if any_moved {
                let pad = 8u32;
                let x0 = min_x.saturating_sub(pad);
                let y0 = min_y.saturating_sub(pad);
                let x1 = (max_x + 1 + pad).min(w);
                let y1 = (max_y + 1 + pad).min(h);
                let cw = x1 - x0;
                let ch = y1 - y0;
                let mut cut = Vec::new();
                for name in ["zh", "hira", "en"] {
                    if let Ok((iw, ih, px)) = read_rgba_png(Path::new(&format!("{out}/{name}.png")))
                    {
                        if iw >= x1 && ih >= y1 {
                            let mut crop = Vec::with_capacity((cw * ch * 4) as usize);
                            for y in y0..y1 {
                                let row_start = ((y * iw + x0) * 4) as usize;
                                let row_end = ((y * iw + x1) * 4) as usize;
                                crop.extend_from_slice(&px[row_start..row_end]);
                            }
                            let _ = write_rgba_png(
                                Path::new(&format!("{out}/{name}-tray.png")),
                                cw,
                                ch,
                                &crop,
                            );
                            if drawn(&crop) {
                                cut.push(name);
                            }
                        }
                    }
                }
                result(
                    "tray-pictures",
                    cut.len() == 3,
                    &format!(
                        "key at ({x0}, {y0}), {cw} x {ch} px, drawn in {}",
                        if cut.is_empty() {
                            "none".to_string()
                        } else {
                            cut.join(", ")
                        }
                    ),
                );
            } else {
                result("tray-pictures", false, "中 and あ show the same screen");
            }
        }
        _ => {
            result(
                "tray-pictures",
                false,
                "failed to read zh.png / hira.png screenshots",
            );
        }
    }

    if failed > 0 { 1 } else { 0 }
}
