// Unit tests for SebType's Apache-2.0 DBusMenu model and StatusNotifierItem ARGB pixmap loader.
// Apache-2.0, SebType.
use sebtype_core::{Core, Engine, Key, Lang, Preedit, Settings};
use sebtype_linux_im::tray_service::{ScrollAccumulator, TrayMenuEntryKind, TrayMenuModel};

#[cfg(has_system_libs)]
use sebtype_linux_im::tray_service::{load_png_as_argb32, load_tray_pixmaps_for_icon};
#[cfg(has_system_libs)]
use std::fs;
#[cfg(has_system_libs)]
use std::path::Path;

struct StubEngine {
    latin: bool,
    alt: bool,
}

impl StubEngine {
    fn new() -> Self {
        Self {
            latin: false,
            alt: false,
        }
    }
}

impl Engine for StubEngine {
    fn key(&mut self, _key: &Key) -> bool {
        false
    }
    fn take_commit(&mut self) -> String {
        String::new()
    }
    fn preedit(&mut self) -> Preedit {
        Preedit::default()
    }
    fn composing(&mut self) -> bool {
        false
    }
    fn flush(&mut self) {}
    fn clear(&mut self) {}
    fn latin(&mut self) -> bool {
        self.latin
    }
    fn set_latin(&mut self, on: bool) {
        self.latin = on;
    }
    fn alternate(&mut self) -> bool {
        self.alt
    }
    fn set_alternate(&mut self, on: bool) {
        self.alt = on;
    }
}

#[test]
fn menu_model_builds_and_increments_revision_on_state_changes() {
    let mut core = Core::with_default_clock(
        Box::new(|l| {
            if l == Lang::English {
                None
            } else {
                Some(Box::new(StubEngine::new()))
            }
        }),
        Settings::default(),
    );

    let mut model = TrayMenuModel::new();
    assert!(model.rebuild(&core.menu()));
    assert_eq!(model.revision(), 1);

    // Rebuilding with identical menu state must not bump revision.
    assert!(!model.rebuild(&core.menu()));
    assert_eq!(model.revision(), 1);

    // Default English: English (checked), 中文, 日本語, Separator, Restart, Exit.
    let en = model.entries();
    assert_eq!(en.len(), 6);
    assert_eq!(en[0].id, 1);
    assert_eq!(en[0].label, "English");
    assert_eq!(en[0].icon_name, "sebtype-en");
    assert!(en[0].is_radio);
    assert!(en[0].checked);
    assert_eq!(en[1].label, "中文 (拼音)");
    assert_eq!(en[1].icon_name, "sebtype-zh");
    assert!(!en[1].checked);
    assert_eq!(en[2].label, "日本語");
    assert_eq!(en[2].icon_name, "sebtype-hira");
    assert!(!en[2].checked);
    assert_eq!(en[3].kind, TrayMenuEntryKind::Separator);
    assert_eq!(en[4].kind, TrayMenuEntryKind::Restart);
    assert_eq!(en[4].icon_name, "view-refresh");
    assert_eq!(en[5].kind, TrayMenuEntryKind::Exit);
    assert_eq!(en[5].icon_name, "application-exit");

    // Switch to Chinese: adds 简 → 繁 switch item + separator, bumps revision.
    core.select_language(Lang::Chinese);
    assert!(model.rebuild(&core.menu()));
    assert_eq!(model.revision(), 2);
    let zh = model.entries();
    assert_eq!(zh.len(), 8);
    assert!(!zh[0].checked);
    assert!(zh[1].checked);
    assert_eq!(zh[3].kind, TrayMenuEntryKind::Separator);
    assert_eq!(zh[4].kind, TrayMenuEntryKind::CoreItem);
    assert_eq!(zh[4].label, "简 → 繁\tCtrl+Shift+F");
    assert_eq!(zh[5].kind, TrayMenuEntryKind::Separator);
    assert_eq!(zh[6].kind, TrayMenuEntryKind::Restart);
    assert_eq!(zh[7].kind, TrayMenuEntryKind::Exit);

    // Toggle to Traditional: label flips to 繁 → 简, bumps revision.
    core.set_alternate(true);
    assert!(model.rebuild(&core.menu()));
    assert_eq!(model.revision(), 3);
    assert_eq!(model.find_by_id(5).unwrap().label, "繁 → 简\tCtrl+Shift+F");

    // Switch to Japanese: shows あ → ア switch item.
    core.select_language(Lang::Japanese);
    assert!(model.rebuild(&core.menu()));
    assert_eq!(model.revision(), 4);
    assert!(model.entries()[2].checked);
    assert_eq!(model.entries()[4].label, "あ → ア\tAlt+`");

    assert!(model.find_by_id(0).is_none());
    assert!(model.find_by_id(99).is_none());
    assert_eq!(model.find_by_id(1).unwrap().label, "English");
}

#[test]
fn scroll_accumulator_handles_vertical_and_ignores_horizontal() {
    let mut acc = ScrollAccumulator::new();
    assert_eq!(acc.add(120, "horizontal"), 0);
    assert_eq!(acc.add(60, "vertical"), 0);
    assert_eq!(acc.add(60, "Vertical"), 1);
    assert_eq!(acc.add(-250, "VERTICAL"), -2);
    assert_eq!(acc.add(-110, "vertical"), -1);
}

#[cfg(has_system_libs)]
fn write_uncompressed_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xffff_ffff;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                if (crc & 1) != 0 {
                    crc = (crc >> 1) ^ 0xedb8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }
    fn adler32(data: &[u8]) -> u32 {
        let mut a: u32 = 1;
        let mut b: u32 = 0;
        for &byte in data {
            a = (a + byte as u32) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }
    fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(tag);
        out.extend_from_slice(payload);
        let c = crc32(&out[start..]);
        out.extend_from_slice(&c.to_be_bytes());
    }

    let mut raw = Vec::with_capacity((height as usize) * (1 + (width as usize) * 4));
    for y in 0..(height as usize) {
        raw.push(0); // filter type None
        let row_bytes = (width as usize) * 4;
        raw.extend_from_slice(&rgba[y * row_bytes..(y + 1) * row_bytes]);
    }
    assert!(raw.len() <= 65535);
    let len = raw.len() as u16;
    let mut zlib = Vec::with_capacity(2 + 5 + raw.len() + 4);
    zlib.push(0x78);
    zlib.push(0x01);
    zlib.push(0x01); // final stored block
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // RGBA
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);

    let mut out = Vec::new();
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &zlib);
    push_chunk(&mut out, b"IEND", &[]);
    fs::write(path, out).expect("write test png");
}

#[cfg(has_system_libs)]
#[test]
fn load_png_as_argb32_preserves_straight_network_byte_order() {
    let tmp_png = std::env::temp_dir().join(format!(
        "sebtype_dbus_tray_test_argb_{}.png",
        std::process::id()
    ));
    // 2x1 RGBA: pixel 0 = (R=0x11, G=0x22, B=0x33, A=0x80), pixel 1 = (R=0xaa, G=0xbb, B=0xcc, A=0xff).
    let rgba = [0x11u8, 0x22, 0x33, 0x80, 0xaa, 0xbb, 0xcc, 0xff];
    write_uncompressed_rgba_png(&tmp_png, 2, 1, &rgba);

    let pm = load_png_as_argb32(&tmp_png);
    let _ = fs::remove_file(&tmp_png);

    let pm = pm.expect("load_png_as_argb32 returned None");
    assert_eq!(pm.width, 2);
    assert_eq!(pm.height, 1);
    assert_eq!(
        pm.argb,
        vec![0x80, 0x11, 0x22, 0x33, 0xff, 0xaa, 0xbb, 0xcc]
    );
}

#[cfg(has_system_libs)]
#[test]
fn load_multi_dpi_tray_pixmaps_from_icons_dir() {
    let icons_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../pc/icons");
    assert!(icons_dir.is_dir(), "expected icons dir at {icons_dir:?}");

    for icon in ["en", "zh", "hira", "kata", "zh-wait"] {
        let pixmaps = load_tray_pixmaps_for_icon(&icons_dir, icon);
        assert!(
            pixmaps.len() >= 6,
            "expected multiple DPI sizes for {icon}, got {}",
            pixmaps.len()
        );
        let mut prev_width = 0i32;
        for pm in &pixmaps {
            assert!(pm.width > prev_width);
            assert_eq!(pm.width, pm.height);
            assert_eq!(
                pm.argb.len(),
                (pm.width as usize) * (pm.height as usize) * 4
            );
            prev_width = pm.width;
        }
    }
}
