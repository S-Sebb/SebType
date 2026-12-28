//! Portable unit tests for TSF conversion-mode mapping, candidate window Z-order band
//! resolution, and `CandidateListSnapshot` paging/selection/bounds handling.

use sebtype_core::Lang;
use sebtype_win_tip::ui_element::{
    conversion_mode_for_icon, is_latin_icon, resolve_candidate_band, CandidateListSnapshot,
    TF_CLUIE_ALL, TF_CONVERSIONMODE_ALPHANUMERIC, TF_CONVERSIONMODE_FULLSHAPE,
    TF_CONVERSIONMODE_KATAKANA, TF_CONVERSIONMODE_NATIVE, ZBID_DESKTOP,
};

#[test]
fn conversion_mode_maps_lang_and_icons() {
    assert!(is_latin_icon("en"));
    assert!(is_latin_icon("zh-a"));
    assert!(is_latin_icon("wb-caps"));
    assert!(!is_latin_icon("zh"));
    assert!(!is_latin_icon("hira"));
    assert!(!is_latin_icon("kata"));

    assert_eq!(
        conversion_mode_for_icon(Lang::English, "zh"),
        TF_CONVERSIONMODE_ALPHANUMERIC
    );
    assert_eq!(
        conversion_mode_for_icon(Lang::Chinese, "en"),
        TF_CONVERSIONMODE_ALPHANUMERIC
    );
    assert_eq!(
        conversion_mode_for_icon(Lang::Chinese, "zh-a"),
        TF_CONVERSIONMODE_ALPHANUMERIC
    );
    assert_eq!(
        conversion_mode_for_icon(Lang::Chinese, "wb-caps"),
        TF_CONVERSIONMODE_ALPHANUMERIC
    );
    assert_eq!(
        conversion_mode_for_icon(Lang::Japanese, "ja-a"),
        TF_CONVERSIONMODE_ALPHANUMERIC
    );
    assert_eq!(
        conversion_mode_for_icon(Lang::Japanese, "kata"),
        TF_CONVERSIONMODE_NATIVE | TF_CONVERSIONMODE_KATAKANA | TF_CONVERSIONMODE_FULLSHAPE
    );
    assert_eq!(
        conversion_mode_for_icon(Lang::Japanese, "hira"),
        TF_CONVERSIONMODE_NATIVE | TF_CONVERSIONMODE_FULLSHAPE
    );
    assert_eq!(
        conversion_mode_for_icon(Lang::Chinese, "zh"),
        TF_CONVERSIONMODE_NATIVE
    );
    assert_eq!(
        conversion_mode_for_icon(Lang::Wubi, "wb"),
        TF_CONVERSIONMODE_NATIVE
    );
}

#[test]
fn candidate_band_preserves_elevated_host_band() {
    assert_eq!(resolve_candidate_band(0), ZBID_DESKTOP);
    assert_eq!(resolve_candidate_band(ZBID_DESKTOP), ZBID_DESKTOP);
    // e.g. ZBID_IMMERSIVE_SEARCH (12) / ZBID_IMMERSIVE_APPCHROME (10)
    assert_eq!(resolve_candidate_band(10), 10);
    assert_eq!(resolve_candidate_band(12), 12);
}

#[test]
fn candidate_snapshot_paging_selection_and_bounds() {
    let mut snap = CandidateListSnapshot::new();
    assert!(snap.is_empty());
    assert_eq!(snap.count(), 0);
    assert_eq!(snap.selection(), 0);
    assert_eq!(snap.page_count(), 0);
    assert_eq!(snap.get_string(0), None);
    assert_eq!(snap.updated_flags(), 0);
    assert!(snap.set_page_indices(&[]));
    assert!(!snap.set_page_indices(&[0]));
    assert_eq!(snap.get_page_indices(&mut []), Ok(0));

    snap.update(
        vec!["你好".to_owned(), "拟好".to_owned(), "你".to_owned()],
        1,
    );
    assert!(!snap.is_empty());
    assert_eq!(snap.count(), 3);
    assert_eq!(snap.selection(), 1);
    assert_eq!(snap.current_page(), 0);
    assert_eq!(snap.updated_flags(), TF_CLUIE_ALL);
    assert_eq!(snap.get_string(0), Some("你好"));
    assert_eq!(snap.get_string(2), Some("你"));
    assert_eq!(snap.get_string(3), None);

    assert_eq!(snap.page_count(), 1);
    assert_eq!(snap.get_page_indices(&mut []), Ok(1));
    let mut buf = [99u32; 2];
    assert_eq!(snap.get_page_indices(&mut buf), Ok(1));
    assert_eq!(buf[0], 0);
    assert!(snap.set_page_indices(&[0]));
    assert!(!snap.set_page_indices(&[1]));
    assert!(!snap.set_page_indices(&[0, 1]));

    // Out-of-range cursor clamps to valid bounds.
    snap.update(vec!["一".to_owned(), "二".to_owned()], 99);
    assert_eq!(snap.selection(), 1);
    snap.update(vec!["一".to_owned(), "二".to_owned()], -5);
    assert_eq!(snap.selection(), 0);

    snap.clear();
    assert!(snap.is_empty());
    assert_eq!(snap.count(), 0);
    assert_eq!(snap.selection(), 0);
    assert_eq!(snap.updated_flags(), 0);
}
