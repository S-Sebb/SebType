//! Types into a private `sebtype-im` on this D-Bus session and saves its candidate window (#94).
//!
//! Port of `pc/configurator/candidate-window.py` to Rust (using `zbus`, `x11rb`, `png`).

use std::env;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::thread;
use std::time::Duration;

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, ImageFormat, MapState};
use x11rb::rust_connection::RustConnection;
use zbus::blocking::Connection;

use crate::private_sebtype::{
    control_set_language, control_state, ibus_create_context, ibus_focus_in,
    ibus_process_key_event, ibus_set_capabilities, ibus_set_cursor_location, IBUS_RELEASE_MASK,
};

pub(crate) fn find_sebtype_popup(
    xconn: &RustConnection,
    screen_num: usize,
) -> Option<(u32, u16, u16)> {
    let root = xconn.setup().roots[screen_num].root;
    let tree = xconn.query_tree(root).ok()?.reply().ok()?;
    for w in tree.children {
        let Some(attrs) = xconn
            .get_window_attributes(w)
            .ok()
            .and_then(|c| c.reply().ok())
        else {
            continue;
        };
        if attrs.map_state != MapState::VIEWABLE {
            continue;
        }
        let Some(prop) = xconn
            .get_property(false, w, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)
            .ok()
            .and_then(|c| c.reply().ok())
        else {
            continue;
        };
        let res_name = prop.value.split(|&b| b == 0).next().unwrap_or(&[]);
        if res_name != b"sebtype-im" {
            continue;
        }
        if let Some(g) = xconn.get_geometry(w).ok().and_then(|c| c.reply().ok()) {
            return Some((w, g.width, g.height));
        }
    }
    None
}

pub(crate) fn capture_bgra(
    xconn: &RustConnection,
    win: u32,
    width: u16,
    height: u16,
) -> Result<Vec<u8>, String> {
    let reply = xconn
        .get_image(ImageFormat::Z_PIXMAP, win, 0, 0, width, height, !0u32)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;
    let expected = width as usize * height as usize * 4;
    if reply.data.len() < expected {
        return Err(format!(
            "XGetImage returned {} bytes, expected at least {expected}",
            reply.data.len()
        ));
    }
    Ok(reply.data)
}

pub(crate) fn write_rgb_png(path: &Path, width: u32, height: u32, rgb: &[u8]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgb).map_err(|e| e.to_string())?;
    Ok(())
}

fn settled(xconn: &RustConnection, screen_num: usize) -> Option<(u32, u16, u16)> {
    let mut last: Option<(u16, u16)> = None;
    for _ in 0..20 {
        thread::sleep(Duration::from_millis(250));
        let found = find_sebtype_popup(xconn, screen_num);
        let size = found.map(|(_, w, h)| (w, h));
        if size.is_some() && size == last {
            return found;
        }
        last = size;
    }
    None
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args.len() > 3 {
        eprintln!("Usage: sebtype-tools candidate-window OUT.png [KEYS [LANG]]");
        return 2;
    }
    let out = &args[0];
    let keys = args.get(1).map(|s| s.as_str()).unwrap_or("nihao");
    let lang = args.get(2).map(|s| s.as_str()).unwrap_or("zh");

    let res = (|| -> Result<(), String> {
        let conn = Connection::session().map_err(|e| format!("session D-Bus: {e}"))?;
        let path = ibus_create_context(&conn, "kate")?.to_string();
        ibus_set_capabilities(&conn, &path, (1 << 0) | (1 << 3))?;
        ibus_focus_in(&conn, &path)?;
        ibus_set_cursor_location(&conn, &path, 60, 60, 1, 20)?;

        let switch_env = env::var("SWITCH").map(|v| !v.is_empty()).unwrap_or(false);
        if keys.is_empty() || switch_env {
            control_set_language(&conn, if lang == "en" { "zh" } else { "en" })?;
            thread::sleep(Duration::from_millis(1500));
        }
        control_set_language(&conn, lang)?;

        let type_keys = |syms: &[u32]| -> Result<(), String> {
            for &k in syms {
                let _ = ibus_process_key_event(&conn, &path, k, 0, 0)?;
                let _ = ibus_process_key_event(&conn, &path, k, 0, IBUS_RELEASE_MASK)?;
            }
            Ok(())
        };

        let (xconn, screen_num) =
            RustConnection::connect(None).map_err(|e| format!("X11 connect: {e}"))?;
        let key_syms: Vec<u32> = keys.chars().map(|c| c as u32).collect();
        let mut found = None;
        for _ in 0..3 {
            type_keys(&key_syms)?;
            if let Some(f) = settled(&xconn, screen_num) {
                found = Some(f);
                break;
            }
            type_keys(&[0xFF1B])?;
        }
        let Some((win, w, h)) = found else {
            return Err("no candidate window, or its size never settled".to_string());
        };

        let raw = capture_bgra(&xconn, win, w, h)?;
        let wu = w as usize;
        let hu = h as usize;
        let mut rgb = vec![0u8; wu * hu * 3];
        let mut alpha = vec![0i32; wu * hu];

        for i in 0..(wu * hu) {
            let b = raw[i * 4] as i32;
            let g = raw[i * 4 + 1] as i32;
            let r = raw[i * 4 + 2] as i32;
            let a = raw[i * 4 + 3] as i32;
            alpha[i] = a;
            let cr = (r + (255 - a) * 0xE9 / 255).clamp(0, 255) as u8;
            let cg = (g + (255 - a) * 0xE6 / 255).clamp(0, 255) as u8;
            let cb = (b + (255 - a) * 0xE1 / 255).clamp(0, 255) as u8;
            rgb[i * 3] = cr;
            rgb[i * 3 + 1] = cg;
            rgb[i * 3 + 2] = cb;
        }
        write_rgb_png(Path::new(out), w as u32, h as u32, &rgb)?;

        // The pig's pink (about #f5a0b4) in the first 40 px.
        let mut pink = 0usize;
        let x_lim = wu.min(40);
        for y in 0..hu {
            for x in 0..x_lim {
                let idx = (y * wu + x) * 3;
                let r = rgb[idx] as i32;
                let g = rgb[idx + 1] as i32;
                let b = rgb[idx + 2] as i32;
                if r > 220 && g > 120 && g < 200 && b > 140 && r - g > 40 {
                    pink += 1;
                }
            }
        }
        let flat = if hu > 1 && wu > 14 && alpha[wu + 14] > 0 && alpha[wu + (wu - 14)] > 0 {
            1
        } else {
            0
        };

        // Dark pixels inside the 3 px border (rows 4..hu-4, cols 4..wu-4).
        let mut first_dark: Option<usize> = None;
        let mut last_dark: Option<usize> = None;
        if hu > 8 && wu > 8 {
            for x in 0..(wu - 8) {
                let mut col_dark = false;
                for y in 4..(hu - 4) {
                    let idx = (y * wu + (x + 4)) * 3;
                    let mx = rgb[idx].max(rgb[idx + 1]).max(rgb[idx + 2]);
                    if mx < 150 {
                        col_dark = true;
                        break;
                    }
                }
                if col_dark {
                    if first_dark.is_none() {
                        first_dark = Some(x);
                    }
                    last_dark = Some(x);
                }
            }
        }
        let gap: isize = match (first_dark, last_dark) {
            (Some(d0), Some(d1)) => d0 as isize - (wu as isize - 9 - d1 as isize),
            _ => 0,
        };

        let mid_y = hu / 2;
        let hex_at = |x: usize| -> String {
            let idx = (mid_y * wu + x) * 3;
            format!("{:02x}{:02x}{:02x}", rgb[idx], rgb[idx + 1], rgb[idx + 2])
        };
        let border = hex_at(1);
        let fill = hex_at(5);

        let shadow_idx = ((hu - 1) * wu + wu / 2) * 3;
        let shadow_diff = (rgb[shadow_idx] as i32 - 0xE7)
            .abs()
            .max((rgb[shadow_idx + 1] as i32 - 0xC9).abs())
            .max((rgb[shadow_idx + 2] as i32 - 0xA4).abs());
        let bare = hu >= 3
            && wu >= 3
            && alpha[2 * wu + 2] == 0
            && alpha[2 * wu + (wu - 3)] == 0
            && alpha[(hu - 3) * wu + 2] == 0;
        let round_ = if bare && shadow_diff < 8 { 1 } else { 0 };
        let icon = control_state(&conn)?.3;

        println!("{w}x{h} {pink} {flat} {gap} {border} {fill} {icon} {round_}");
        Ok(())
    })();

    match res {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
