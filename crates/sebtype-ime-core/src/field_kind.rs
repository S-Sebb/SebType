//! Android `InputType` / `EditorInfo` bitmask classification (`FieldKind.kt`).

// Standard Android `android.text.InputType` bitmasks.
pub const TYPE_MASK_CLASS: i32 = 0x0000_000f;
pub const TYPE_MASK_VARIATION: i32 = 0x0000_0ff0;
pub const TYPE_NULL: i32 = 0x0000_0000;
pub const TYPE_CLASS_TEXT: i32 = 0x0000_0001;
pub const TYPE_CLASS_NUMBER: i32 = 0x0000_0002;
pub const TYPE_CLASS_PHONE: i32 = 0x0000_0003;
pub const TYPE_CLASS_DATETIME: i32 = 0x0000_0004;

pub const TYPE_NUMBER_VARIATION_PASSWORD: i32 = 0x0000_0010;

pub const TYPE_DATETIME_VARIATION_DATE: i32 = 0x0000_0010;
pub const TYPE_DATETIME_VARIATION_TIME: i32 = 0x0000_0020;

pub const TYPE_TEXT_VARIATION_URI: i32 = 0x0000_0010;
pub const TYPE_TEXT_VARIATION_EMAIL_ADDRESS: i32 = 0x0000_0020;
pub const TYPE_TEXT_VARIATION_PASSWORD: i32 = 0x0000_0080;
pub const TYPE_TEXT_VARIATION_VISIBLE_PASSWORD: i32 = 0x0000_0090;
pub const TYPE_TEXT_VARIATION_WEB_EMAIL_ADDRESS: i32 = 0x0000_00d0;
pub const TYPE_TEXT_VARIATION_WEB_PASSWORD: i32 = 0x0000_00e0;

pub const TYPE_TEXT_FLAG_CAP_CHARACTERS: i32 = 0x0000_1000;
pub const TYPE_TEXT_FLAG_CAP_WORDS: i32 = 0x0000_2000;
pub const TYPE_TEXT_FLAG_CAP_SENTENCES: i32 = 0x0000_4000;
pub const TYPE_TEXT_FLAG_NO_SUGGESTIONS: i32 = 0x0008_0000;

// Standard Android `android.view.inputmethod.EditorInfo` bitmasks.
pub const IME_MASK_ACTION: i32 = 0x0000_00ff;
pub const IME_ACTION_GO: i32 = 0x0000_0002;
pub const IME_ACTION_SEARCH: i32 = 0x0000_0003;
pub const IME_ACTION_SEND: i32 = 0x0000_0004;
pub const IME_ACTION_NEXT: i32 = 0x0000_0005;
pub const IME_ACTION_DONE: i32 = 0x0000_0006;
pub const IME_ACTION_PREVIOUS: i32 = 0x0000_0007;
pub const IME_FLAG_NO_PERSONALIZED_LEARNING: i32 = 0x0100_0000;
pub const IME_FLAG_NO_ENTER_ACTION: i32 = 0x4000_0000;

// `NativeCore.FIELD_*` constants.
pub const FIELD_TEXT: i32 = 0;
pub const FIELD_PLAIN: i32 = 1;
pub const FIELD_NUMBER: i32 = 2;
pub const FIELD_PHONE: i32 = 3;
pub const FIELD_PASSWORD: i32 = 4;

/// What the Enter key shows and performs (`FieldKind.Enter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EnterAction {
    Newline = 0,
    Go = 1,
    Search = 2,
    Send = 3,
    Next = 4,
    Previous = 5,
    Done = 6,
    Custom = 7,
}

/// Optional specialized numeric/date/phone keypad layout name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PadKind {
    None = 0,
    Pin = 1,
    Numpad = 2,
    Date = 3,
    Time = 4,
    Datetime = 5,
    Phone = 6,
}

impl PadKind {
    pub const fn as_str(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Pin => Some("pin"),
            Self::Numpad => Some("numpad"),
            Self::Date => Some("date"),
            Self::Time => Some("time"),
            Self::Datetime => Some("datetime"),
            Self::Phone => Some("phone"),
        }
    }
}

/// Classification of an Android `EditorInfo` for keyboard layout, enter key, learning, and engine mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldClassification {
    pub field: i32,
    pub learns: bool,
    pub pad: PadKind,
    pub number_row: bool,
    pub enter: EnterAction,
    pub english_field: i32,
    pub plain_latin: bool,
}

impl FieldClassification {
    /// Packs the classification into a compact `i64` bitfield for zero-allocation JNI transfer.
    ///
    /// Layout:
    /// - bits `0..=3`: `field`
    /// - bit `4`: `learns`
    /// - bits `5..=7`: `pad`
    /// - bit `8`: `number_row`
    /// - bits `9..=12`: `enter`
    /// - bits `13..=16`: `english_field`
    /// - bit `17`: `plain_latin`
    pub const fn pack(self) -> i64 {
        ((self.field as i64) & 0xF)
            | ((self.learns as i64) << 4)
            | (((self.pad as i64) & 0x7) << 5)
            | ((self.number_row as i64) << 8)
            | (((self.enter as i64) & 0xF) << 9)
            | (((self.english_field as i64) & 0xF) << 13)
            | ((self.plain_latin as i64) << 17)
    }
}

/// Resolves the Enter key action from `imeOptions` and whether `EditorInfo.actionLabel != null`.
pub const fn classify_enter(ime_options: i32, has_action_label: bool) -> EnterAction {
    if (ime_options & IME_FLAG_NO_ENTER_ACTION) != 0 {
        return EnterAction::Newline;
    }
    if has_action_label {
        return EnterAction::Custom;
    }
    match ime_options & IME_MASK_ACTION {
        IME_ACTION_GO => EnterAction::Go,
        IME_ACTION_SEARCH => EnterAction::Search,
        IME_ACTION_SEND => EnterAction::Send,
        IME_ACTION_NEXT => EnterAction::Next,
        IME_ACTION_PREVIOUS => EnterAction::Previous,
        IME_ACTION_DONE => EnterAction::Done,
        _ => EnterAction::Newline,
    }
}

/// Classifies an Android `EditorInfo` (`inputType`, `imeOptions`, `actionLabel != null`).
pub const fn classify_field(
    input_type: i32,
    ime_options: i32,
    has_action_label: bool,
) -> FieldClassification {
    let variation = input_type & TYPE_MASK_VARIATION;
    let no_learning = (ime_options & IME_FLAG_NO_PERSONALIZED_LEARNING) != 0;
    let enter = classify_enter(ime_options, has_action_label);

    match input_type & TYPE_MASK_CLASS {
        TYPE_CLASS_NUMBER => {
            let pin = variation == TYPE_NUMBER_VARIATION_PASSWORD;
            let field = if pin { FIELD_PASSWORD } else { FIELD_NUMBER };
            FieldClassification {
                field,
                learns: !pin && !no_learning,
                pad: if pin { PadKind::Pin } else { PadKind::Numpad },
                number_row: false,
                enter,
                english_field: field,
                plain_latin: false,
            }
        }
        TYPE_CLASS_DATETIME => {
            let pad = match variation {
                TYPE_DATETIME_VARIATION_DATE => PadKind::Date,
                TYPE_DATETIME_VARIATION_TIME => PadKind::Time,
                _ => PadKind::Datetime,
            };
            FieldClassification {
                field: FIELD_NUMBER,
                learns: !no_learning,
                pad,
                number_row: false,
                enter,
                english_field: FIELD_NUMBER,
                plain_latin: false,
            }
        }
        TYPE_CLASS_PHONE => FieldClassification {
            field: FIELD_PHONE,
            learns: !no_learning,
            pad: PadKind::Phone,
            number_row: false,
            enter,
            english_field: FIELD_PHONE,
            plain_latin: false,
        },
        TYPE_CLASS_TEXT => match variation {
            TYPE_TEXT_VARIATION_PASSWORD
            | TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
            | TYPE_TEXT_VARIATION_WEB_PASSWORD => FieldClassification {
                field: FIELD_PASSWORD,
                learns: false,
                pad: PadKind::None,
                number_row: true,
                enter,
                english_field: FIELD_PASSWORD,
                plain_latin: true,
            },
            TYPE_TEXT_VARIATION_EMAIL_ADDRESS | TYPE_TEXT_VARIATION_WEB_EMAIL_ADDRESS => {
                FieldClassification {
                    field: FIELD_TEXT,
                    learns: false,
                    pad: PadKind::None,
                    number_row: true,
                    enter,
                    english_field: FIELD_PLAIN,
                    plain_latin: true,
                }
            }
            TYPE_TEXT_VARIATION_URI => FieldClassification {
                field: FIELD_TEXT,
                learns: false,
                pad: PadKind::None,
                number_row: false,
                enter,
                english_field: FIELD_PLAIN,
                plain_latin: true,
            },
            _ => {
                let english_field = if (input_type & TYPE_TEXT_FLAG_NO_SUGGESTIONS) != 0 {
                    FIELD_PLAIN
                } else {
                    FIELD_TEXT
                };
                FieldClassification {
                    field: FIELD_TEXT,
                    learns: !no_learning,
                    pad: PadKind::None,
                    number_row: false,
                    enter,
                    english_field,
                    plain_latin: false,
                }
            }
        },
        _ => FieldClassification {
            field: FIELD_TEXT,
            learns: !no_learning,
            pad: PadKind::None,
            number_row: false,
            enter: EnterAction::Newline,
            english_field: FIELD_TEXT,
            plain_latin: false,
        },
    }
}

/// Extracts Android `TextUtils.getCapsMode` capitalisation flags from `inputType`.
pub const fn caps_flags(input_type: i32) -> i32 {
    if (input_type & TYPE_MASK_CLASS) != TYPE_CLASS_TEXT {
        return 0;
    }
    input_type
        & (TYPE_TEXT_FLAG_CAP_SENTENCES | TYPE_TEXT_FLAG_CAP_WORDS | TYPE_TEXT_FLAG_CAP_CHARACTERS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_text_password_email_uri_and_no_suggestions() {
        let pw = classify_field(
            TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_PASSWORD,
            IME_ACTION_DONE,
            false,
        );
        assert_eq!(pw.field, FIELD_PASSWORD);
        assert_eq!(pw.english_field, FIELD_PASSWORD);
        assert!(!pw.learns);
        assert!(pw.number_row);
        assert!(pw.plain_latin);
        assert_eq!(pw.pad, PadKind::None);
        assert_eq!(pw.enter, EnterAction::Done);

        let email = classify_field(
            TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_EMAIL_ADDRESS,
            IME_ACTION_NEXT,
            false,
        );
        assert_eq!(email.field, FIELD_TEXT);
        assert_eq!(email.english_field, FIELD_PLAIN);
        assert!(!email.learns);
        assert!(email.number_row);
        assert!(email.plain_latin);
        assert_eq!(email.enter, EnterAction::Next);

        let uri = classify_field(
            TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_URI,
            IME_ACTION_GO,
            false,
        );
        assert_eq!(uri.field, FIELD_TEXT);
        assert_eq!(uri.english_field, FIELD_PLAIN);
        assert!(!uri.learns);
        assert!(!uri.number_row);
        assert!(uri.plain_latin);
        assert_eq!(uri.enter, EnterAction::Go);

        let no_sugg = classify_field(
            TYPE_CLASS_TEXT | TYPE_TEXT_FLAG_NO_SUGGESTIONS,
            IME_ACTION_SEARCH | IME_FLAG_NO_PERSONALIZED_LEARNING,
            false,
        );
        assert_eq!(no_sugg.field, FIELD_TEXT);
        assert_eq!(no_sugg.english_field, FIELD_PLAIN);
        assert!(!no_sugg.learns);
        assert!(!no_sugg.plain_latin);
        assert_eq!(no_sugg.enter, EnterAction::Search);
    }

    #[test]
    fn classifies_numeric_datetime_phone_and_raw_fields() {
        let pin = classify_field(
            TYPE_CLASS_NUMBER | TYPE_NUMBER_VARIATION_PASSWORD,
            IME_ACTION_DONE,
            false,
        );
        assert_eq!(pin.field, FIELD_PASSWORD);
        assert!(!pin.learns);
        assert_eq!(pin.pad, PadKind::Pin);
        assert_eq!(pin.pad.as_str(), Some("pin"));

        let num = classify_field(TYPE_CLASS_NUMBER, 0, false);
        assert_eq!(num.field, FIELD_NUMBER);
        assert!(num.learns);
        assert_eq!(num.pad, PadKind::Numpad);

        let date = classify_field(TYPE_CLASS_DATETIME | TYPE_DATETIME_VARIATION_DATE, 0, false);
        assert_eq!(date.pad, PadKind::Date);
        let time = classify_field(TYPE_CLASS_DATETIME | TYPE_DATETIME_VARIATION_TIME, 0, false);
        assert_eq!(time.pad, PadKind::Time);
        let dt = classify_field(TYPE_CLASS_DATETIME, 0, false);
        assert_eq!(dt.pad, PadKind::Datetime);

        let phone = classify_field(TYPE_CLASS_PHONE, IME_ACTION_SEND, false);
        assert_eq!(phone.field, FIELD_PHONE);
        assert_eq!(phone.pad, PadKind::Phone);
        assert_eq!(phone.enter, EnterAction::Send);

        // Raw TYPE_NULL always gets EnterAction::Newline even if ime_options carries an action.
        let raw = classify_field(TYPE_NULL, IME_ACTION_DONE, true);
        assert_eq!(raw.field, FIELD_TEXT);
        assert_eq!(raw.enter, EnterAction::Newline);
    }

    #[test]
    fn enter_action_precedence_matches_android() {
        assert_eq!(
            classify_enter(IME_ACTION_DONE | IME_FLAG_NO_ENTER_ACTION, true),
            EnterAction::Newline
        );
        assert_eq!(classify_enter(IME_ACTION_DONE, true), EnterAction::Custom);
        assert_eq!(
            classify_enter(IME_ACTION_PREVIOUS, false),
            EnterAction::Previous
        );
    }

    #[test]
    fn pack_round_trips_all_bits() {
        let fc = classify_field(
            TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_WEB_EMAIL_ADDRESS,
            IME_ACTION_SEND,
            false,
        );
        let packed = fc.pack();
        assert_eq!((packed & 0xF) as i32, fc.field);
        assert_eq!(((packed >> 4) & 1) != 0, fc.learns);
        assert_eq!(((packed >> 5) & 0x7) as u8, fc.pad as u8);
        assert_eq!(((packed >> 8) & 1) != 0, fc.number_row);
        assert_eq!(((packed >> 9) & 0xF) as u8, fc.enter as u8);
        assert_eq!(((packed >> 13) & 0xF) as i32, fc.english_field);
        assert_eq!(((packed >> 17) & 1) != 0, fc.plain_latin);
    }

    #[test]
    fn caps_flags_masks_text_class_only() {
        let flags = TYPE_TEXT_FLAG_CAP_SENTENCES | TYPE_TEXT_FLAG_CAP_WORDS;
        assert_eq!(caps_flags(TYPE_CLASS_TEXT | flags), flags);
        assert_eq!(caps_flags(TYPE_CLASS_NUMBER | flags), 0);
        assert_eq!(caps_flags(TYPE_NULL), 0);
    }
}
