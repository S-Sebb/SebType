//! Full-width Chinese punctuation mapping and post-digit ASCII separator state machine.

/// Tracks whether the user just committed an ASCII digit or a half-width separator after a digit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DigitSepState {
    #[default]
    Idle,
    AfterDigit,
    AfterSep(char),
}

/// Stateful Chinese full-width punctuation converter (paired quotes + digit decimal/time separator).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PunctuationState {
    double_quote_open: bool,
    single_quote_open: bool,
    digit_sep: DigitSepState,
}

impl PunctuationState {
    pub(super) fn reset_digit_separator(&mut self) {
        self.digit_sep = DigitSepState::Idle;
    }

    pub(super) fn reset_quotes(&mut self) {
        self.double_quote_open = false;
        self.single_quote_open = false;
    }

    /// Synchronizes quote parity from surrounding `before` text after a cursor jump or context change.
    /// Sets each quote flag to `true` only if the last relevant curly quote in `before` is an opening
    /// quote (`“` / `‘`); resets to `false` on empty or unquoted text.
    pub(super) fn sync_quotes_from_context(&mut self, before: &str) {
        self.double_quote_open = before
            .chars()
            .rev()
            .find(|&c| c == '“' || c == '”')
            .is_some_and(|c| c == '“');
        self.single_quote_open = before
            .chars()
            .rev()
            .find(|&c| c == '‘' || c == '’')
            .is_some_and(|c| c == '‘');
    }

    pub(super) fn mark_digit_committed(&mut self) {
        self.digit_sep = DigitSepState::AfterDigit;
    }

    /// Maps an ASCII punctuation character when full-width punctuation is enabled.
    /// Returns `Some(text)` if the character was converted to a committed string.
    pub(super) fn map(&mut self, ch: char, full_width: bool) -> Option<&'static str> {
        if !full_width {
            self.digit_sep = DigitSepState::Idle;
            return None;
        }
        if matches!(ch, ',' | '.' | ':') {
            match self.digit_sep {
                DigitSepState::AfterDigit => {
                    self.digit_sep = DigitSepState::AfterSep(ch);
                    return Some(match ch {
                        ',' => ",",
                        '.' => ".",
                        _ => ":",
                    });
                }
                DigitSepState::AfterSep(prev) if prev == ch => {
                    self.digit_sep = DigitSepState::Idle;
                    return Some(match ch {
                        ',' => "，",
                        '.' => "。",
                        _ => "：",
                    });
                }
                _ => {}
            }
        }
        self.digit_sep = DigitSepState::Idle;

        let mapped = match ch {
            ',' => "，",
            '.' => "。",
            ';' => "；",
            ':' => "：",
            '?' => "？",
            '!' => "！",
            '(' => "（",
            ')' => "）",
            '<' => "《",
            '>' => "》",
            '[' => "【",
            ']' => "】",
            '\\' => "、",
            '^' => "……",
            '_' => "——",
            '$' => "￥",
            '~' => "～",
            '"' => {
                let q = if self.double_quote_open { "”" } else { "“" };
                self.double_quote_open = !self.double_quote_open;
                q
            }
            '\'' => {
                let q = if self.single_quote_open { "’" } else { "‘" };
                self.single_quote_open = !self.single_quote_open;
                q
            }
            _ => return None,
        };
        Some(mapped)
    }
}
