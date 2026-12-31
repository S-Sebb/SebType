//! Portable unit tests for TSF UTF-16 surrounding-text sanitization and per-context stub-TSF
//! gating (`sebtype_win_tip::surrounding`). Runs on both Linux and Windows CI.

use sebtype_win_tip::surrounding::{
    resolve_field_probe, sanitize_surrounding_utf16, InputField, SurroundingGate,
};

#[test]
fn sanitize_preserves_bmp_cjk_and_valid_surrogate_pairs() {
    // Empty raw slice (TSF `moved == 0`) stays `Some(empty)`.
    assert_eq!(sanitize_surrounding_utf16(&[]), Some(Vec::new()));

    // BMP + CJK + valid emoji surrogate pair (U+1F600 = 0xD83D, 0xDE00) + CJK Ext-B (U+20000 = 0xD840, 0xDC00).
    let text = "今天😀𠀀abc";
    let raw: Vec<u16> = text.encode_utf16().collect();
    let out = sanitize_surrounding_utf16(&raw).expect("valid text preserved");
    assert_eq!(String::from_utf16(&out).unwrap(), text);
}

#[test]
fn sanitize_strips_leading_low_and_trailing_high_surrogates() {
    // Single and multiple leading orphan low surrogates.
    let single_lead = [0xDC00, '中' as u16, '文' as u16];
    let out = sanitize_surrounding_utf16(&single_lead).expect("keeps CJK after leading low");
    assert_eq!(String::from_utf16(&out).unwrap(), "中文");

    let multi_lead = [0xDC00, 0xDC01, b'a' as u16, b'b' as u16];
    let out = sanitize_surrounding_utf16(&multi_lead).expect("keeps ASCII after multiple lows");
    assert_eq!(String::from_utf16(&out).unwrap(), "ab");

    // Single and multiple trailing orphan high surrogates.
    let single_trail = ['今' as u16, '天' as u16, 0xD83D];
    let out = sanitize_surrounding_utf16(&single_trail).expect("keeps CJK before trailing high");
    assert_eq!(String::from_utf16(&out).unwrap(), "今天");

    let multi_trail = [b'x' as u16, 0xD83D, 0xD83E];
    let out = sanitize_surrounding_utf16(&multi_trail).expect("keeps ASCII before multiple highs");
    assert_eq!(String::from_utf16(&out).unwrap(), "x");

    // Leading low + valid surrogate pair + trailing high.
    let mixed = [0xDC00, 0xD83D, 0xDE00, 0xD83D];
    let out = sanitize_surrounding_utf16(&mixed).expect("keeps interior valid pair");
    assert_eq!(String::from_utf16(&out).unwrap(), "😀");

    // Unpaired high immediately before a valid surrogate pair.
    let dup_high = [0xD83D, 0xD83D, 0xDE00];
    let out = sanitize_surrounding_utf16(&dup_high).expect("keeps second valid pair");
    assert_eq!(String::from_utf16(&out).unwrap(), "😀");
}

#[test]
fn sanitize_strips_fffc_without_fusing_unpaired_surrogates() {
    // 0xFFFC between an unpaired high surrogate and an unpaired low surrogate must NOT fuse them
    // into a bogus astral scalar (U+1F600).
    let raw = [b'a' as u16, 0xD83D, 0xFFFC, 0xDE00, b'b' as u16];
    let out = sanitize_surrounding_utf16(&raw).expect("keeps surrounding ASCII");
    assert_eq!(out, vec![b'a' as u16, b'b' as u16]);
    assert_eq!(String::from_utf16(&out).unwrap(), "ab");

    // 0xFFFC adjacent to a real surrogate pair preserves the pair.
    let with_pair = [0xD83D, 0xDE00, 0xFFFC, '中' as u16];
    let out = sanitize_surrounding_utf16(&with_pair).expect("keeps valid pair and CJK");
    assert_eq!(String::from_utf16(&out).unwrap(), "😀中");
}

#[test]
fn sanitize_returns_none_when_non_empty_buffer_becomes_empty() {
    // Non-empty TSF ranges containing only U+FFFC embedded objects or orphan surrogates must
    // return `None` rather than `Some(vec![])`, so callers never falsely treat the field as empty.
    assert_eq!(sanitize_surrounding_utf16(&[0xFFFC]), None);
    assert_eq!(sanitize_surrounding_utf16(&[0xFFFC, 0xFFFC]), None);
    assert_eq!(sanitize_surrounding_utf16(&[0xDC00]), None);
    assert_eq!(sanitize_surrounding_utf16(&[0xD83D]), None);
    assert_eq!(sanitize_surrounding_utf16(&[0xD83D, 0xFFFC, 0xDE00]), None);
}

#[test]
fn surrounding_gate_blocks_stub_empty_wipes_and_allows_proven_clears() {
    let mut gate = SurroundingGate::new();
    assert!(!gate.is_supported());

    // Stub TSF host (Electron/WeChat/game/terminal) returning `moved == 0` on FocusIn and every
    // first keystroke must NEVER send `has_before = true, before = ""`.
    assert_eq!(gate.filter(Some(String::new())), None);
    assert_eq!(gate.filter(Some(String::new())), None);
    assert!(!gate.is_supported());

    // Failed or embedded-only reads (`None`) also leave support unproven.
    assert_eq!(gate.filter(None), None);
    assert!(!gate.is_supported());

    // Real TSF host returns non-empty surrounding text -> proves support and forwards it.
    assert_eq!(
        gate.filter(Some("你好".to_owned())),
        Some("你好".to_owned())
    );
    assert!(gate.is_supported());

    // Once proven on this `ITfContext`, clearing/submitting the field (`moved == 0`) DOES
    // forward `Some("")` (`has_before = true, before = ""`) to flush `pending_turn`.
    assert_eq!(gate.filter(Some(String::new())), Some(String::new()));
    assert!(gate.is_supported());

    // Transient TSF failure (`None`, e.g., lock busy or U+FFFC-only) still returns `None` without
    // losing proven status on this context.
    assert_eq!(gate.filter(None), None);
    assert!(gate.is_supported());
    assert_eq!(gate.filter(Some(String::new())), Some(String::new()));

    // Switching TSF focus to a new `ITfContext` resets support so a subsequent stub host cannot
    // inherit the prior real context's proven flag.
    gate.reset();
    assert!(!gate.is_supported());
    assert_eq!(gate.filter(Some(String::new())), None);
}

#[test]
fn resolve_field_probe_fails_closed_when_scope_inspection_fails() {
    // Genuinely unsupported GUID_PROP_INPUTSCOPE preserves the Text fallback and caches it.
    assert_eq!(
        resolve_field_probe(false, true, false, InputField::Text),
        (Some(InputField::Text), InputField::Text)
    );
    assert_eq!(
        resolve_field_probe(false, false, false, InputField::Text),
        (Some(InputField::Text), InputField::Text)
    );

    // When GUID_PROP_INPUTSCOPE exists, empty GetSelection or failed GetValue/GetInputScopes
    // (`!inspected`) or failed edit session (`!read_ok`) MUST neither cache nor return Text;
    // it fails closed as `InputField::Unknown` so keystrokes and surrounding reads are bypassed.
    assert_eq!(
        resolve_field_probe(true, true, false, InputField::Text),
        (None, InputField::Unknown)
    );
    assert_eq!(
        resolve_field_probe(true, false, false, InputField::Text),
        (None, InputField::Unknown)
    );
    assert_eq!(
        resolve_field_probe(true, false, true, InputField::Password),
        (None, InputField::Unknown)
    );

    // Successful inspection caches and returns the classified field.
    assert_eq!(
        resolve_field_probe(true, true, true, InputField::Text),
        (Some(InputField::Text), InputField::Text)
    );
    assert_eq!(
        resolve_field_probe(true, true, true, InputField::Private),
        (Some(InputField::Private), InputField::Private)
    );
    assert_eq!(
        resolve_field_probe(true, true, true, InputField::Password),
        (Some(InputField::Password), InputField::Password)
    );
}
