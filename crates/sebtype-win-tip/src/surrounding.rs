//! Portable UTF-16 surrounding-text sanitization, input-scope classification fallback, and
//! per-context stub-TSF gating.
//!
//! Compiled on both Linux and Windows so unit tests verify surrogate hygiene, embedded-object
//! stripping, fail-closed input-scope probing, and stub-host empty-range filtering without
//! requiring a Windows TSF host.

const TS_CHAR_EMBEDDED: u16 = 0xFFFC;

/// Classification of the focused TSF input field from `GUID_PROP_INPUTSCOPE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputField {
    Unknown,
    Text,
    Private,
    Password,
}

/// Resolves an uncached `ITfContext` input-scope probe into `(cache_update, effective_field)`.
///
/// - When the context does not expose `GUID_PROP_INPUTSCOPE` (`!has_prop`), preserves the
///   established `InputField::Text` fallback and caches it.
/// - When `GUID_PROP_INPUTSCOPE` is present (`has_prop`), caches and returns `found` only if the
///   edit session succeeded AND scope inspection actually evaluated the selection (`read_ok &&
///   inspected`). Otherwise returns `InputField::Unknown` without caching so keystrokes and
///   surrounding-text reads bypass the IME until classification succeeds.
pub fn resolve_field_probe(
    has_prop: bool,
    read_ok: bool,
    inspected: bool,
    found: InputField,
) -> (Option<InputField>, InputField) {
    if !has_prop {
        (Some(InputField::Text), InputField::Text)
    } else if read_ok && inspected {
        (Some(found), found)
    } else {
        (None, InputField::Unknown)
    }
}

#[inline]
fn is_high_surrogate(c: u16) -> bool {
    (0xD800..=0xDBFF).contains(&c)
}

#[inline]
fn is_low_surrogate(c: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&c)
}

/// Sanitizes raw UTF-16 code units read from `ITfRange::GetText` before the caret:
/// - Strips `U+FFFC` (`TS_CHAR_EMBEDDED`) without fusing an unpaired high surrogate before it
///   with an unpaired low surrogate after it.
/// - Drops leading, trailing, and interior unpaired surrogates while preserving valid surrogate
///   pairs (e.g. emoji or CJK Extension B+).
/// - Returns `Some(Vec::new())` only when `raw` itself was empty (`moved == 0`).
/// - Returns `None` when `raw` was non-empty (embedded objects or orphan surrogates existed
///   before the caret) and sanitization stripped every unit, so callers never mistake a non-empty
///   field containing an embedded object for a genuinely empty field.
pub fn sanitize_surrounding_utf16(raw: &[u16]) -> Option<Vec<u16>> {
    if raw.is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let u = raw[i];
        if u == TS_CHAR_EMBEDDED {
            i += 1;
            continue;
        }
        if is_high_surrogate(u) {
            if let Some(&next) = raw.get(i + 1) {
                if is_low_surrogate(next) {
                    out.push(u);
                    out.push(next);
                    i += 2;
                    continue;
                }
            }
            // Unpaired high surrogate (at end, before U+FFFC, or before a non-low surrogate).
            i += 1;
            continue;
        }
        if is_low_surrogate(u) {
            // Unpaired low surrogate (at start, after U+FFFC, or after a non-high surrogate).
            i += 1;
            continue;
        }
        out.push(u);
        i += 1;
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Per-`ITfContext` gate that prevents stub TSF hosts (Electron, WeChat/QQ, games, terminals)
/// returning `shift_start(..., moved == 0)` from wiping live engine context on every first
/// keystroke.
///
/// Reset whenever TSF focus switches to a new `ITfContext`. Once a context has returned any
/// non-empty surrounding text, it has proven real TSF text-store support, so a subsequent empty
/// read (`Some("")`) IS forwarded (`has_before = true, before = ""`) to flush `pending_turn` and
/// clear live context when the user clears or submits the field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SurroundingGate {
    supported: bool,
}

impl SurroundingGate {
    pub const fn new() -> Self {
        Self { supported: false }
    }

    pub const fn is_supported(&self) -> bool {
        self.supported
    }

    pub fn reset(&mut self) {
        self.supported = false;
    }

    /// Filters a raw surrounding-text read (`None` = TSF read failed or a non-empty buffer became
    /// empty after sanitization; `Some("")` = `moved == 0`; `Some(non_empty)` = real text).
    /// Returns `Some(text)` when the caller should send `has_before = true, before = text`, or
    /// `None` when the caller should leave `has_before = false`.
    pub fn filter(&mut self, read: Option<String>) -> Option<String> {
        let text = read?;
        if !text.is_empty() {
            self.supported = true;
            return Some(text);
        }
        if self.supported {
            Some(text)
        } else {
            None
        }
    }
}
