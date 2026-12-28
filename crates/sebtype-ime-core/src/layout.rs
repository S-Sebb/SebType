//! SebType keyboard layout JSON parser (`Layout.kt`), cell/keycap geometry,
//! long-press popup grid geometry, and touch hit-testing (`KeyboardView.kt`).

use crate::json::{self, JsonValue};

/// Key action codes matching `Layout.Code` ordinals 1:1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyCode {
    Text = 0,
    T9 = 1,
    T9Sep = 2,
    T9Clear = 3,
    T9Mode = 4,
    Gap = 5,
    Shift = 6,
    Delete = 7,
    Symbols = 8,
    Symbols2 = 9,
    Digits = 10,
    Letters = 11,
    Globe = 12,
    Keyboards = 13,
    Space = 14,
    Enter = 15,
}

impl KeyCode {
    pub fn from_i32(v: i32) -> Option<Self> {
        match v {
            0 => Some(Self::Text),
            1 => Some(Self::T9),
            2 => Some(Self::T9Sep),
            3 => Some(Self::T9Clear),
            4 => Some(Self::T9Mode),
            5 => Some(Self::Gap),
            6 => Some(Self::Shift),
            7 => Some(Self::Delete),
            8 => Some(Self::Symbols),
            9 => Some(Self::Symbols2),
            10 => Some(Self::Digits),
            11 => Some(Self::Letters),
            12 => Some(Self::Globe),
            13 => Some(Self::Keyboards),
            14 => Some(Self::Space),
            15 => Some(Self::Enter),
            _ => None,
        }
    }

    pub fn from_name(name: &str) -> Result<Self, String> {
        match name.to_ascii_uppercase().as_str() {
            "TEXT" => Ok(Self::Text),
            "T9" => Ok(Self::T9),
            "T9_SEP" => Ok(Self::T9Sep),
            "T9_CLEAR" => Ok(Self::T9Clear),
            "T9_MODE" => Ok(Self::T9Mode),
            "GAP" => Ok(Self::Gap),
            "SHIFT" => Ok(Self::Shift),
            "DELETE" => Ok(Self::Delete),
            "SYMBOLS" => Ok(Self::Symbols),
            "SYMBOLS2" => Ok(Self::Symbols2),
            "DIGITS" => Ok(Self::Digits),
            "LETTERS" => Ok(Self::Letters),
            "GLOBE" => Ok(Self::Globe),
            "KEYBOARDS" => Ok(Self::Keyboards),
            "SPACE" => Ok(Self::Space),
            "ENTER" => Ok(Self::Enter),
            _ => Err(format!("unknown key code '{name}'")),
        }
    }

    /// Shift, delete, page, and language keys (drawn pink).
    pub const fn is_function(self) -> bool {
        !matches!(
            self,
            Self::Text | Self::T9 | Self::T9Sep | Self::Space | Self::Enter
        )
    }

    /// Text/T9 keys that follow a sliding finger (`slides`).
    pub const fn is_typing(self) -> bool {
        matches!(self, Self::Text | Self::T9 | Self::T9Sep)
    }
}

/// A parsed key definition on a layout row (or long-press alternate).
#[derive(Debug, Clone, PartialEq)]
pub struct KeyDef {
    pub code: KeyCode,
    pub text: String,
    pub label: String,
    pub width: f32,
    pub hint: Option<String>,
    pub more: Vec<KeyDef>,
    pub currency: bool,
    pub pink: bool,
    pub sub: Option<String>,
}

/// A row of keys with relative row height (`1.0` standard, `0.9` number row).
#[derive(Debug, Clone, PartialEq)]
pub struct RowDef {
    pub keys: Vec<KeyDef>,
    pub height: f32,
}

/// A parsed keyboard page (`assets/layouts/<name>.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutPage {
    pub name: String,
    pub rows: Vec<RowDef>,
    pub nine_key: bool,
    pub sidebar_width: f32,
    pub sidebar_rows: i32,
}

/// Parses a SebType layout JSON document for `lang` (`"en"`, `"zh"`, `"ja"`) and `full_width`.
pub fn parse_layout(
    name: &str,
    json_str: &str,
    lang: &str,
    full_width: bool,
) -> Result<LayoutPage, String> {
    let root = json::parse(json_str).map_err(|e| e.to_string())?;
    let rows_val = root
        .get("rows")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| "layout JSON missing 'rows' array".to_owned())?;

    let mut rows = Vec::with_capacity(rows_val.len());
    for row_val in rows_val {
        if let Some(arr) = row_val.as_array() {
            rows.push(RowDef {
                keys: parse_keys(arr, lang, full_width)?,
                height: 1.0,
            });
        } else if row_val.as_object().is_some() {
            let keys_arr = row_val
                .get("keys")
                .and_then(JsonValue::as_array)
                .ok_or_else(|| "row object missing 'keys' array".to_owned())?;
            let height = row_val
                .get("height")
                .and_then(JsonValue::as_f64)
                .unwrap_or(1.0) as f32;
            rows.push(RowDef {
                keys: parse_keys(keys_arr, lang, full_width)?,
                height,
            });
        } else {
            return Err("row entry must be an array or object".to_owned());
        }
    }

    let nine_key = root
        .get("nineKey")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let sidebar_width = root
        .get("sidebarWidth")
        .and_then(JsonValue::as_f64)
        .unwrap_or(0.0) as f32;
    let sidebar_rows = root
        .get("sidebarRows")
        .and_then(JsonValue::as_f64)
        .unwrap_or(0.0) as i32;

    Ok(LayoutPage {
        name: name.to_owned(),
        rows,
        nine_key,
        sidebar_width,
        sidebar_rows,
    })
}

fn parse_keys(arr: &[JsonValue], lang: &str, full_width: bool) -> Result<Vec<KeyDef>, String> {
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(parse_key(item, lang, full_width)?);
    }
    Ok(out)
}

fn merge_object(dst: &mut Vec<(String, JsonValue)>, src: &[(String, JsonValue)]) {
    for (k, v) in src {
        if let Some(existing) = dst.iter_mut().find(|(ek, _)| ek == k) {
            existing.1 = v.clone();
        } else {
            dst.push((k.clone(), v.clone()));
        }
    }
}

fn obj_get<'a>(obj: &'a [(String, JsonValue)], key: &str) -> Option<&'a JsonValue> {
    obj.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn parse_key(val: &JsonValue, lang: &str, full_width: bool) -> Result<KeyDef, String> {
    if let Some(s) = val.as_str() {
        return Ok(KeyDef {
            code: KeyCode::Text,
            text: s.to_owned(),
            label: s.to_owned(),
            width: 1.0,
            hint: None,
            more: Vec::new(),
            currency: false,
            pink: false,
            sub: None,
        });
    }

    let raw_obj = val
        .as_object()
        .ok_or_else(|| "key entry must be string or object".to_owned())?;
    let mut o: Vec<(String, JsonValue)> = raw_obj.to_vec();

    // Shallow-merge language override, then optional half-width override (matching Layout.kt).
    if let Some(over) = obj_get(&o, lang)
        .and_then(JsonValue::as_object)
        .map(|s| s.to_vec())
    {
        merge_object(&mut o, &over);
    }
    if !full_width {
        if let Some(over) = obj_get(&o, "half")
            .and_then(JsonValue::as_object)
            .map(|s| s.to_vec())
        {
            merge_object(&mut o, &over);
        }
    }

    if let Some(gap) = obj_get(&o, "gap").and_then(JsonValue::as_f64) {
        return Ok(KeyDef {
            code: KeyCode::Gap,
            text: String::new(),
            label: String::new(),
            width: gap as f32,
            hint: None,
            more: Vec::new(),
            currency: false,
            pink: false,
            sub: None,
        });
    }

    let code = match obj_get(&o, "code").and_then(JsonValue::as_str) {
        Some(c) => KeyCode::from_name(c)?,
        None => KeyCode::Text,
    };
    let default_text = if code == KeyCode::Space { " " } else { "" };
    let text = obj_get(&o, "text")
        .and_then(JsonValue::as_str)
        .unwrap_or(default_text)
        .to_owned();
    let label = obj_get(&o, "label")
        .and_then(JsonValue::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| text.clone());
    let width = obj_get(&o, "width")
        .and_then(JsonValue::as_f64)
        .unwrap_or(1.0) as f32;
    let hint = obj_get(&o, "hint")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let more = match obj_get(&o, "more").and_then(JsonValue::as_array) {
        Some(arr) => parse_keys(arr, lang, full_width)?,
        None => Vec::new(),
    };
    let currency = obj_get(&o, "currency")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let pink = obj_get(&o, "pink")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let sub = obj_get(&o, "sub")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Ok(KeyDef {
        code,
        text,
        label,
        width,
        hint,
        more,
        currency,
        pink,
        sub,
    })
}

/// Encodes a [`LayoutPage`] into a compact little-endian byte stream for zero-JSON JNI transfer.
///
/// Format:
/// - `nine_key: u8`
/// - `sidebar_width: f32`
/// - `sidebar_rows: i32`
/// - `row_count: u32`
/// - For each row:
///   - `height: f32`
///   - `key_count: u32`
///   - For each key (recursively):
///     - `code: u8`
///     - `flags: u8` (`bit 0 = currency`, `bit 1 = pink`, `bit 2 = has_hint`, `bit 3 = has_sub`)
///     - `width: f32`
///     - `text`: `u16` byte length + UTF-8 bytes
///     - `label`: `u16` byte length + UTF-8 bytes
///     - if `has_hint`: `u16` byte length + UTF-8 bytes
///     - if `has_sub`: `u16` byte length + UTF-8 bytes
///     - `more_count: u16` + recursive keys
pub fn encode_layout(page: &LayoutPage) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    out.push(page.nine_key as u8);
    out.extend_from_slice(&page.sidebar_width.to_le_bytes());
    out.extend_from_slice(&page.sidebar_rows.to_le_bytes());
    out.extend_from_slice(&(page.rows.len() as u32).to_le_bytes());
    for row in &page.rows {
        out.extend_from_slice(&row.height.to_le_bytes());
        out.extend_from_slice(&(row.keys.len() as u32).to_le_bytes());
        for key in &row.keys {
            encode_key(key, &mut out);
        }
    }
    out
}

fn push_str_u16(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    debug_assert!(bytes.len() <= u16::MAX as usize);
    out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn encode_key(key: &KeyDef, out: &mut Vec<u8>) {
    out.push(key.code as u8);
    let flags = (key.currency as u8)
        | ((key.pink as u8) << 1)
        | ((key.hint.is_some() as u8) << 2)
        | ((key.sub.is_some() as u8) << 3);
    out.push(flags);
    out.extend_from_slice(&key.width.to_le_bytes());
    push_str_u16(out, &key.text);
    push_str_u16(out, &key.label);
    if let Some(hint) = &key.hint {
        push_str_u16(out, hint);
    }
    if let Some(sub) = &key.sub {
        push_str_u16(out, sub);
    }
    out.extend_from_slice(&(key.more.len() as u16).to_le_bytes());
    for m in &key.more {
        encode_key(m, out);
    }
}

// ---- Keyboard geometry & hit-testing (migrated from KeyboardView.kt) ----

pub const MODE_MIN_HEIGHT: f32 = 0.8;
pub const MIN_KEY_WIDTH_DP: f32 = 22.0;
pub const SIDE_PADDING_DP: f32 = 2.0;
pub const TOP_PADDING_DP: f32 = 4.2;
pub const SPLIT_HALF: f32 = 0.36;
pub const FACE_LEFT_DP: f32 = 0.5;
pub const FACE_RIGHT_DP: f32 = 1.0;
pub const FACE_HEIGHT: f32 = 0.83;
pub const FACE_GROWTH: f32 = 0.08;
pub const FACE_GROWTH_MAX_DP: f32 = 4.0;
pub const LETTER_DP: f32 = 27.5;
pub const OTHER_KEYBOARDS: i32 = -1;

/// Axis-aligned rectangle in pixels (`KeyboardView`'s `Box`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectBox {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectBox {
    #[inline]
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    #[inline]
    pub fn center_x(self) -> f32 {
        (self.left + self.right) * 0.5
    }

    #[inline]
    pub fn center_y(self) -> f32 {
        (self.top + self.bottom) * 0.5
    }

    #[inline]
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    #[inline]
    pub fn dist_sq(self, x: f32, y: f32) -> f32 {
        let dx = (self.left - x).max(0.0).max(x - self.right);
        let dy = (self.top - y).max(0.0).max(y - self.bottom);
        dx * dx + dy * dy
    }
}

/// Key text scale share (`1.0` on docked keyboards, smaller on tiny floating keyboards, #283).
#[inline]
pub fn key_text_scale(height_scale: f32, key_width_dp: f32) -> f32 {
    1.0_f32
        .min(height_scale / MODE_MIN_HEIGHT)
        .min(key_width_dp / MIN_KEY_WIDTH_DP)
}

/// Sum of row heights in row units (computed in `f64` to match Kotlin `sumOf { it.height.toDouble() }.toFloat()`).
#[inline]
pub fn rows_height(row_heights: &[f32]) -> f32 {
    row_heights.iter().map(|&h| h as f64).sum::<f64>() as f32
}

/// Total keys height in px (`TOP_PADDING_DP * density + rows_height * row_height`).
#[inline]
pub fn keys_height(row_heights: &[f32], row_height: f32, density: f32) -> f32 {
    TOP_PADDING_DP * density + rows_height(row_heights) * row_height
}

/// Stretched row height so pages without a number row match `fill_rows` height (#531).
#[inline]
pub fn page_row_height(row_heights: &[f32], fill_rows: f32, row_height: f32) -> f32 {
    let own = rows_height(row_heights);
    if own > 0.0 && own < fill_rows {
        row_height * fill_rows / own
    } else {
        row_height
    }
}

/// Keycap face rectangle inside a touch `cell` (#329).
#[inline]
pub fn key_face(cell: RectBox, density: f32, text_scale: f32) -> RectBox {
    let h = (cell.bottom - cell.top) * FACE_HEIGHT;
    let middle = cell.top + h / 2.0;
    let grow = (h * FACE_GROWTH / 2.0).min(FACE_GROWTH_MAX_DP * density);
    RectBox {
        left: cell.left + FACE_LEFT_DP * density * text_scale,
        top: middle - h / 2.0 - grow,
        right: cell.right - FACE_RIGHT_DP * density * text_scale,
        bottom: middle + h / 2.0 + grow,
    }
}

/// Horizontal interior room inside a keycap's outline and shadow (#283, #329).
#[inline]
pub fn keycap_room(key_width: f32, density: f32, text_scale: f32, key_px: f32) -> f32 {
    key_width - (FACE_LEFT_DP + FACE_RIGHT_DP) * density * text_scale - 3.0 * key_px
}

/// Uniform fitted letter size given the widest glyph ink width at `size` and available `room`.
#[inline]
pub fn letter_fitted_size(widest: f32, size: f32, room: f32) -> f32 {
    if widest > room + 1.0 {
        size * room / widest
    } else {
        size
    }
}

/// A laid-out key cell pairing a flat key index with its touch cell [`RectBox`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LaidOutCell {
    pub key_index: usize,
    pub box_rect: RectBox,
}

/// Computes touch cell rectangles for flat rows of keys (`row_heights`, `row_key_counts`,
/// `key_codes`, `key_widths`) in a view `width` px wide.
///
/// Mirrors `KeyboardView.kt`'s `keyCells`: omits `Gap`, and in split mode duplicates keys
/// straddling the center (`width <= 1`) or splits wider keys (`space`) into left/right halves.
#[allow(clippy::too_many_arguments)]
pub fn layout_cells_flat(
    row_heights: &[f32],
    row_key_counts: &[i32],
    key_codes: &[i32],
    key_widths: &[f32],
    width: f32,
    row_height: f32,
    density: f32,
    split: bool,
) -> Vec<LaidOutCell> {
    let side = SIDE_PADDING_DP * density;
    let unit = (width - 2.0 * side) / 10.0;
    let half = SPLIT_HALF * (width - 2.0 * side) / 5.0;
    let left_x = |u: f32| side + if split { u * half } else { u * unit };
    let right_x = |u: f32| width - side - (10.0 - u) * half;

    let mut y = TOP_PADDING_DP * density;
    let mut out = Vec::with_capacity(key_codes.len() + 4);
    let mut flat_idx = 0usize;

    for (&rh, &count) in row_heights.iter().zip(row_key_counts.iter()) {
        let h = rh * row_height;
        let mut u = 0.0_f32;
        let n = count.max(0) as usize;
        for _ in 0..n {
            if flat_idx >= key_codes.len() || flat_idx >= key_widths.len() {
                break;
            }
            let code = key_codes[flat_idx];
            let kw = key_widths[flat_idx];
            let end = u + kw;
            if code != KeyCode::Gap as i32 {
                if !split || end <= 5.0 {
                    out.push(LaidOutCell {
                        key_index: flat_idx,
                        box_rect: RectBox::new(left_x(u), y, left_x(end), y + h),
                    });
                } else if u >= 5.0 {
                    out.push(LaidOutCell {
                        key_index: flat_idx,
                        box_rect: RectBox::new(right_x(u), y, right_x(end), y + h),
                    });
                } else if kw <= 1.0 {
                    out.push(LaidOutCell {
                        key_index: flat_idx,
                        box_rect: RectBox::new(left_x(u), y, left_x(end), y + h),
                    });
                    out.push(LaidOutCell {
                        key_index: flat_idx,
                        box_rect: RectBox::new(right_x(u), y, right_x(end), y + h),
                    });
                } else {
                    out.push(LaidOutCell {
                        key_index: flat_idx,
                        box_rect: RectBox::new(left_x(u), y, left_x(5.0), y + h),
                    });
                    out.push(LaidOutCell {
                        key_index: flat_idx,
                        box_rect: RectBox::new(right_x(5.0), y, right_x(end), y + h),
                    });
                }
            }
            u = end;
            flat_idx += 1;
        }
        y += h;
    }

    out
}

/// Convenience wrapper over [`layout_cells_flat`] for a slice of [`RowDef`].
pub fn layout_cells(
    rows: &[RowDef],
    width: f32,
    row_height: f32,
    density: f32,
    split: bool,
) -> Vec<(KeyDef, RectBox)> {
    let row_heights: Vec<f32> = rows.iter().map(|r| r.height).collect();
    let row_key_counts: Vec<i32> = rows.iter().map(|r| r.keys.len() as i32).collect();
    let mut flat_keys = Vec::new();
    let mut key_codes = Vec::new();
    let mut key_widths = Vec::new();
    for row in rows {
        for k in &row.keys {
            flat_keys.push(k);
            key_codes.push(k.code as i32);
            key_widths.push(k.width);
        }
    }
    layout_cells_flat(
        &row_heights,
        &row_key_counts,
        &key_codes,
        &key_widths,
        width,
        row_height,
        density,
        split,
    )
    .into_iter()
    .map(|c| (flat_keys[c.key_index].clone(), c.box_rect))
    .collect()
}

/// Coarse layout geometry calculation returning `[textScale, keyPx, cellCount, ... 9 floats per cell]`
/// where each cell is `[keyIndex as f32, cellL, cellT, cellR, cellB, faceL, faceT, faceR, faceB]`.
#[allow(clippy::too_many_arguments)]
pub fn compute_layout_geometry(
    row_heights: &[f32],
    row_key_counts: &[i32],
    key_codes: &[i32],
    key_widths: &[f32],
    width: f32,
    row_height: f32,
    density: f32,
    height_scale: f32,
    split: bool,
    px: f32,
) -> Vec<f32> {
    let side = SIDE_PADDING_DP * density;
    let unit = (width - 2.0 * side) / 10.0;
    let half = SPLIT_HALF * (width - 2.0 * side) / 5.0;
    let text_scale = key_text_scale(height_scale, (if split { half } else { unit }) / density);
    let key_px = ((px * text_scale).round() as i32).max(1) as f32;

    let cells = layout_cells_flat(
        row_heights,
        row_key_counts,
        key_codes,
        key_widths,
        width,
        row_height,
        density,
        split,
    );

    let mut out = Vec::with_capacity(3 + cells.len() * 9);
    out.push(text_scale);
    out.push(key_px);
    out.push(cells.len() as f32);
    for c in cells {
        let face = key_face(c.box_rect, density, text_scale);
        out.push(c.key_index as f32);
        out.push(c.box_rect.left);
        out.push(c.box_rect.top);
        out.push(c.box_rect.right);
        out.push(c.box_rect.bottom);
        out.push(face.left);
        out.push(face.top);
        out.push(face.right);
        out.push(face.bottom);
    }
    out
}

/// Returns the index of the key cell under `(x, y)`, or the nearest cell if between keys/edges.
/// Returns `None` when `y < 0` or `y > height`, or when `boxes` is empty.
pub fn key_at(boxes: &[RectBox], x: f32, y: f32, height: f32) -> Option<usize> {
    if y < 0.0 || y > height || boxes.is_empty() {
        return None;
    }
    if let Some(idx) = boxes.iter().position(|c| c.contains(x, y)) {
        return Some(idx);
    }
    let mut best_idx = 0usize;
    let mut best_dist = boxes[0].dist_sq(x, y);
    for (i, c) in boxes.iter().enumerate().skip(1) {
        let d = c.dist_sq(x, y);
        if d < best_dist {
            best_dist = d;
            best_idx = i;
        }
    }
    Some(best_idx)
}

/// Same as [`key_at`] on a packed `[left, top, right, bottom, ...]` float slice.
pub fn key_at_packed(packed_boxes: &[f32], x: f32, y: f32, height: f32) -> Option<usize> {
    let count = packed_boxes.len() / 4;
    if y < 0.0 || y > height || count == 0 {
        return None;
    }
    for i in 0..count {
        let b = RectBox::new(
            packed_boxes[i * 4],
            packed_boxes[i * 4 + 1],
            packed_boxes[i * 4 + 2],
            packed_boxes[i * 4 + 3],
        );
        if b.contains(x, y) {
            return Some(i);
        }
    }
    let mut best_idx = 0usize;
    let mut best_dist = f32::INFINITY;
    for i in 0..count {
        let b = RectBox::new(
            packed_boxes[i * 4],
            packed_boxes[i * 4 + 1],
            packed_boxes[i * 4 + 2],
            packed_boxes[i * 4 + 3],
        );
        let d = b.dist_sq(x, y);
        if d < best_dist {
            best_dist = d;
            best_idx = i;
        }
    }
    Some(best_idx)
}

/// Whether a finger pressed on `from_code` (cell `from_box`) slid past `hysteresis` onto `to_code` (#382).
#[inline]
pub fn slides(
    from_code: KeyCode,
    from_box: RectBox,
    to_code: KeyCode,
    x: f32,
    y: f32,
    hysteresis: f32,
) -> bool {
    if !from_code.is_typing() || !to_code.is_typing() {
        return false;
    }
    from_box.dist_sq(x, y) >= hysteresis * hysteresis
}

/// Resolves the target key index if a finger held on `from` slid onto another typing key (#382).
pub fn slid_to_packed(
    codes: &[i32],
    packed_boxes: &[f32],
    from: usize,
    x: f32,
    y: f32,
    height: f32,
    hysteresis: f32,
) -> Option<usize> {
    let target = key_at_packed(packed_boxes, x, y, height)?;
    if target == from
        || from >= codes.len()
        || target >= codes.len()
        || (from + 1) * 4 > packed_boxes.len()
    {
        return None;
    }
    let from_code = KeyCode::from_i32(codes[from])?;
    let to_code = KeyCode::from_i32(codes[target])?;
    let from_box = RectBox::new(
        packed_boxes[from * 4],
        packed_boxes[from * 4 + 1],
        packed_boxes[from * 4 + 2],
        packed_boxes[from * 4 + 3],
    );
    if slides(from_code, from_box, to_code, x, y, hysteresis) {
        Some(target)
    } else {
        None
    }
}

/// Computes the long-press alternate popup cell rectangles in popup-layer coordinates (`KeyboardView.panelFor`).
#[allow(clippy::too_many_arguments)]
pub fn panel_cells(
    count: usize,
    key_rect: RectBox,
    width: f32,
    row_height: f32,
    density: f32,
    px: f32,
    nine_key: bool,
    off_x: f32,
    off_y: f32,
) -> Vec<RectBox> {
    if count == 0 {
        return Vec::new();
    }
    let side = SIDE_PADDING_DP * density;
    let unit = (width - 2.0 * side) / 10.0;
    if !unit.is_finite() || unit <= 0.0 {
        return Vec::new();
    }
    let rows = count.div_ceil(5);
    let cols = count.div_ceil(rows);
    let cell_h = row_height * 0.82;
    let column = (((key_rect.center_x() - side) / unit) as i32).clamp(0, 9);
    let cols_i = cols as i32;
    let mut right = ((cols_i - 1) - (cols_i - 1) / 2).min(9 - column);
    let left = (cols_i - 1 - right).min(column);
    right = cols_i - 1 - left;
    let order: Vec<i32> = (0..cols_i * 2)
        .map(|it| if it % 2 == 1 { (it + 1) / 2 } else { -it / 2 })
        .filter(|&v| v >= -left && v <= right)
        .collect();
    let x0 = key_rect.center_x() - unit / 2.0 + off_x;
    let gap = if nine_key && key_rect.top < row_height * 0.5 {
        6.0 * density
    } else {
        17.0 * density
    };
    let mut bottom = key_rect.top + off_y - gap;
    let top = bottom - (rows as f32) * cell_h;
    if top < 2.0 * px {
        bottom += 2.0 * px - top;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let col_offset = order[i % cols] as f32;
        let x = x0 + col_offset * unit;
        let y = bottom - ((i / cols + 1) as f32) * cell_h;
        out.push(RectBox::new(x, y, x + unit, y + cell_h));
    }
    out
}

/// Resolves which row of the held globe list `(x, y)` is over, or `-1` (#526).
pub fn list_row_packed(rows_packed: &[f32], globe: RectBox, x: f32, y: f32, slop: f32) -> i32 {
    let count = rows_packed.len() / 4;
    if count == 0 || globe.contains(x, y) {
        return -1;
    }
    let first_left = rows_packed[0];
    let top = rows_packed[1];
    let first_right = rows_packed[2];
    let bottom = rows_packed[(count - 1) * 4 + 3];
    if x < first_left - slop || x > first_right + slop || y < top - slop || y > bottom + slop {
        return -1;
    }
    for i in 0..count {
        let row_bottom = rows_packed[i * 4 + 3];
        if y < row_bottom {
            return i as i32;
        }
    }
    (count - 1) as i32
}

/// What row `index` of the held globe's list picks (`OTHER_KEYBOARDS` after `shown`, `None` out of range).
pub fn globe_pick(shown: &[i32], index: i32) -> Option<i32> {
    if index < 0 {
        return None;
    }
    let idx = index as usize;
    if idx == shown.len() {
        Some(OTHER_KEYBOARDS)
    } else {
        shown.get(idx).copied()
    }
}

/// What a second finger down does to a key already held (`KeyboardView`'s `Roll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum RollAction {
    Keep = 0,
    Close = 1,
    Type = 2,
}

pub const fn roll_action(code: KeyCode, list_open: bool) -> RollAction {
    if matches!(code, KeyCode::Shift) {
        RollAction::Keep
    } else if list_open {
        RollAction::Close
    } else {
        RollAction::Type
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn assets_layouts_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../android/app/src/main/assets/layouts")
    }

    fn load_fixture(name: &str, lang: &str, full_width: bool) -> LayoutPage {
        let path = assets_layouts_dir().join(format!("{name}.json"));
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        parse_layout(name, &raw, lang, full_width)
            .unwrap_or_else(|e| panic!("failed to parse {name} ({lang}): {e}"))
    }

    #[test]
    fn parses_all_real_android_layout_fixtures() {
        let pages = [
            "letters",
            "letters_9key",
            "numbers",
            "symbols",
            "symbols2",
            "digits",
            "numpad",
            "pin",
            "phone",
            "date",
            "time",
            "datetime",
        ];
        for page in pages {
            for lang in ["en", "zh", "ja"] {
                for full in [true, false] {
                    let parsed = load_fixture(page, lang, full);
                    assert!(!parsed.rows.is_empty(), "{page} ({lang}) had no rows");
                    let encoded = encode_layout(&parsed);
                    assert!(encoded.len() > 13, "{page} encoded too short");
                }
            }
        }
    }

    #[test]
    fn cjk_currency_and_chinese_period_and_nine_key_halfwidth_match_spec() {
        for lang in ["zh", "ja"] {
            let syms = load_fixture("symbols", lang, true);
            let currency = syms
                .rows
                .iter()
                .flat_map(|r| &r.keys)
                .find(|k| k.currency)
                .unwrap();
            assert_eq!(currency.hint.as_deref(), Some("$"));
            assert_eq!(currency.more[0].text, "$");
            assert!(!currency.more.iter().any(|k| k.text == "¥"));
        }

        let nine_zh = load_fixture("letters_9key", "zh", true);
        assert!(nine_zh.nine_key);
        assert!((nine_zh.sidebar_width - 1.6).abs() < 1e-4);
        assert_eq!(nine_zh.sidebar_rows, 3);
        let sep = &nine_zh.rows[0].keys[1];
        assert_eq!(sep.code, KeyCode::T9Sep);
        assert_eq!(sep.label, "1");
        assert_eq!(sep.sub.as_deref(), Some("分词"));
        assert_eq!(sep.text, "@");

        let nine_half = load_fixture("letters_9key", "zh", false);
        let clear = nine_half.rows[1].keys.last().unwrap();
        assert_eq!(clear.code, KeyCode::T9Clear);
        assert_eq!(clear.label, ",");
        let more_texts: Vec<&str> = clear.more.iter().map(|k| k.text.as_str()).collect();
        assert_eq!(more_texts, vec!["\\", ":", ";", "?", "!"]);
    }

    #[test]
    fn keycaps_never_overlap_and_stay_within_bounds() {
        let density = 2.625_f32;
        let letters = load_fixture("letters", "en", true);
        let numbers = load_fixture("numbers", "en", true);
        for split in [false, true] {
            for with_numbers in [false, true] {
                let mut rows = Vec::new();
                if with_numbers {
                    rows.extend(numbers.rows.clone());
                }
                rows.extend(letters.rows.clone());
                let width = 411.0 * density;
                let row_h = 59.3 * density;
                let row_heights: Vec<f32> = rows.iter().map(|r| r.height).collect();
                let height = keys_height(&row_heights, row_h, density);
                let cells = layout_cells(&rows, width, row_h, density, split);
                let key_w = if split {
                    SPLIT_HALF * (width - 4.0 * density) / 5.0
                } else {
                    (width - 4.0 * density) / 10.0
                };
                let scale = key_text_scale(1.0, key_w / density);
                let faces: Vec<RectBox> = cells
                    .iter()
                    .map(|(_, b)| key_face(*b, density, scale))
                    .collect();
                for f in &faces {
                    assert!(
                        f.left >= 0.0 && f.top >= 0.0 && f.right <= width && f.bottom <= height,
                        "face {f:?} outside {width}x{height}"
                    );
                }
                for i in 0..faces.len() {
                    for j in (i + 1)..faces.len() {
                        let (a, b) = (faces[i], faces[j]);
                        let overlap = a.left < b.right
                            && b.left < a.right
                            && a.top < b.bottom
                            && b.top < a.bottom;
                        assert!(!overlap, "overlap between {a:?} and {b:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn hit_testing_and_slide_hysteresis_and_globe_list() {
        let density = 2.625_f32;
        let letters = load_fixture("letters", "en", true);
        let width = 411.0 * density;
        let row_h = 59.3 * density;
        let row_heights: Vec<f32> = letters.rows.iter().map(|r| r.height).collect();
        let height = keys_height(&row_heights, row_h, density);
        let laid = layout_cells(&letters.rows, width, row_h, density, false);
        let codes: Vec<i32> = laid.iter().map(|(k, _)| k.code as i32).collect();
        let packed: Vec<f32> = laid
            .iter()
            .flat_map(|(_, b)| [b.left, b.top, b.right, b.bottom])
            .collect();

        let q_idx = laid.iter().position(|(k, _)| k.text == "q").unwrap();
        let w_idx = laid.iter().position(|(k, _)| k.text == "w").unwrap();
        let q = laid[q_idx].1;
        let w = laid[w_idx].1;
        let y = q.center_y();

        assert_eq!(key_at_packed(&packed, q.center_x(), y, height), Some(q_idx));
        assert_eq!(key_at_packed(&packed, q.center_x(), -1.0, height), None);
        // Under 8dp hysteresis stays on q; past 8dp slides onto w.
        assert_eq!(
            slid_to_packed(
                &codes,
                &packed,
                q_idx,
                q.right + 7.0 * density,
                y,
                height,
                8.0 * density
            ),
            None
        );
        assert_eq!(
            slid_to_packed(
                &codes,
                &packed,
                q_idx,
                w.center_x(),
                y,
                height,
                8.0 * density
            ),
            Some(w_idx)
        );

        // Held globe list geometry.
        let list_boxes = [
            100.0, 100.0, 300.0, 150.0, // row 0
            100.0, 150.0, 300.0, 200.0, // row 1
            100.0, 200.0, 300.0, 250.0, // row 2
            100.0, 250.0, 300.0, 300.0, // row 3
        ];
        let globe = RectBox::new(100.0, 320.0, 160.0, 400.0);
        assert_eq!(list_row_packed(&list_boxes, globe, 200.0, 120.0, 25.0), 0);
        assert_eq!(list_row_packed(&list_boxes, globe, 200.0, 310.0, 25.0), 3);
        assert_eq!(list_row_packed(&list_boxes, globe, 130.0, 340.0, 25.0), -1);
        assert_eq!(globe_pick(&[0, 1, 2], 1), Some(1));
        assert_eq!(globe_pick(&[0, 1, 2], 3), Some(OTHER_KEYBOARDS));
        assert_eq!(globe_pick(&[0, 1, 2], 4), None);
        assert_eq!(roll_action(KeyCode::Shift, false), RollAction::Keep);
        assert_eq!(roll_action(KeyCode::Globe, true), RollAction::Close);
        assert_eq!(roll_action(KeyCode::Text, false), RollAction::Type);
    }

    #[test]
    fn panel_cells_handles_non_positive_unit_and_out_of_range_column() {
        let rect = RectBox::new(-100.0, 100.0, -60.0, 140.0);
        assert!(panel_cells(4, rect, 0.0, 50.0, 2.0, 1.0, false, 0.0, 0.0).is_empty());
        assert!(panel_cells(4, rect, 8.0, 50.0, 2.0, 1.0, false, 0.0, 0.0).is_empty());
        assert_eq!(
            panel_cells(4, rect, 400.0, 50.0, 2.0, 1.0, false, 0.0, 0.0).len(),
            4
        );
        let far_right = RectBox::new(900.0, 100.0, 940.0, 140.0);
        assert_eq!(
            panel_cells(4, far_right, 400.0, 50.0, 2.0, 1.0, false, 0.0, 0.0).len(),
            4
        );
    }
}
