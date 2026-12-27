//! Rime `*.custom.yaml` patches, edited as lines so the entries and comments setup-ime and the user put
//! there stay. An entry is a line `  key: value` right under `patch:`, plus the more-indented lines (or
//! `  - ` list items) below it.

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn entry_key(line: &str) -> Option<&str> {
    if indent(line) != 2 || line.trim_start().starts_with(['#', '-']) {
        return None;
    }
    line.trim_start().split_once(':').map(|(k, _)| k)
}

fn continues(line: &str) -> bool {
    !line.trim().is_empty()
        && (indent(line) > 2 || (indent(line) == 2 && line.trim_start().starts_with("- ")))
}

/// The value written after `key:`, without its comment.
pub fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find(|l| entry_key(l) == Some(key))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.split(" #").next().unwrap_or(v).trim().trim_matches('"'))
}

/// The lines under `key:`, trimmed.
pub fn block(text: &str, key: &str) -> Vec<String> {
    let mut lines = text.lines().skip_while(|l| entry_key(l) != Some(key));
    if lines.next().is_none() {
        return vec![];
    }
    lines
        .take_while(|l| continues(l))
        .map(|l| l.trim().to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE: &str = "patch:\n  schema/name: \".中文\"  # SebType (#69)\n  # Caps Lock, see lua/caps_passthrough.lua\n  engine/processors/@before 0: lua_processor@*caps_passthrough\n  speller/algebra/+:\n    - derive/^z/zh/\n    - derive/^zh/z/\n  key_binder/bindings/+:\n  - { when: always, toggle: traditionalization, accept: Control+Shift+f }\n";

    #[test]
    fn reads_values_and_blocks() {
        assert_eq!(value(LIVE, "schema/name"), Some(".中文"));
        assert_eq!(value(LIVE, "menu/page_size"), None);
        assert_eq!(
            block(LIVE, "speller/algebra/+"),
            ["- derive/^z/zh/", "- derive/^zh/z/"]
        );
        assert_eq!(block(LIVE, "key_binder/bindings/+").len(), 1);
    }
}
