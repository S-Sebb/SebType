//! Builds SebType's keyboard emoji list from Unicode's `emoji-test.txt`, CLDR annotations,
//! and SebType's `ascii.txt`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde_json::Value;

const TONES: [u32; 5] = [0x1F3FB, 0x1F3FC, 0x1F3FD, 0x1F3FE, 0x1F3FF];

fn is_tone(cp: u32) -> bool {
    TONES.contains(&cp)
}

type LangAnnotations = (HashMap<String, String>, HashMap<String, Vec<String>>);

fn load_lang_annotations(
    annotations_json: &str,
    derived_json: &str,
) -> Result<LangAnnotations, String> {
    let mut names: HashMap<String, String> = HashMap::new();
    let mut keywords: HashMap<String, Vec<String>> = HashMap::new();

    // An emoji's own annotation wins over a derived one (load derived first, then annotations).
    for raw in [derived_json, annotations_json] {
        let d: Value =
            serde_json::from_str(raw).map_err(|e| format!("CLDR JSON parse error: {e}"))?;
        let key = if d.get("annotationsDerived").is_some() {
            "annotationsDerived"
        } else {
            "annotations"
        };
        let map = d
            .get(key)
            .and_then(|v| v.get("annotations"))
            .and_then(|v| v.as_object())
            .ok_or_else(|| format!("missing {key}.annotations object in CLDR JSON"))?;
        for (e, v) in map {
            let clean = e.replace('\u{FE0F}', "");
            if let Some(tts) = v
                .get("tts")
                .and_then(|t| t.as_array())
                .and_then(|a| a.first())
                .and_then(|s| s.as_str())
            {
                names.insert(clean.clone(), tts.to_string());
            }
            if let Some(def) = v.get("default").and_then(|d| d.as_array()) {
                let list: Vec<String> = def
                    .iter()
                    .filter_map(|item| item.as_str().map(String::from))
                    .collect();
                keywords.insert(clean, list);
            }
        }
    }
    Ok((names, keywords))
}

struct BaseEmoji {
    emoji: String,
    english: String,
    variants: Vec<String>,
}

/// Pure in-memory generator matching `data/emoji/make.py` byte-for-byte.
#[allow(clippy::too_many_arguments)]
pub fn generate_emoji_text(
    emoji_test: &str,
    ann_en: &str,
    derived_en: &str,
    ann_zh: &str,
    derived_zh: &str,
    ann_ja: &str,
    derived_ja: &str,
    ascii_faces: &str,
) -> Result<String, String> {
    let langs = [
        load_lang_annotations(ann_en, derived_en)?,
        load_lang_annotations(ann_zh, derived_zh)?,
        load_lang_annotations(ann_ja, derived_ja)?,
    ];

    let mut groups: Vec<(String, Vec<BaseEmoji>)> = Vec::new();
    let mut has_base = false;

    for line in emoji_test.lines() {
        if let Some(rest) = line.strip_prefix("# group: ") {
            groups.push((rest.trim().to_string(), Vec::new()));
            continue;
        }
        if line.trim().is_empty() || line.starts_with('#') || !line.contains("; fully-qualified") {
            continue;
        }
        let code_part = line.split(';').next().unwrap_or("");
        let mut cps = Vec::new();
        for hex in code_part.split_whitespace() {
            let cp = u32::from_str_radix(hex, 16)
                .map_err(|e| format!("invalid hex code point {hex:?}: {e}"))?;
            cps.push(cp);
        }
        let emoji: String = cps
            .iter()
            .map(|&cp| char::from_u32(cp).ok_or_else(|| format!("invalid Unicode scalar {cp:#x}")))
            .collect::<Result<String, _>>()?;

        let after_hash = line
            .split_once('#')
            .map(|(_, rhs)| rhs)
            .ok_or_else(|| format!("missing '#' comment in emoji-test line: {line}"))?;
        let english = after_hash
            .splitn(4, ' ')
            .nth(3)
            .unwrap_or("")
            .trim()
            .to_string();

        let tones: Vec<u32> = cps.iter().copied().filter(|&c| is_tone(c)).collect();
        if !tones.is_empty() {
            if has_base {
                let plain: Vec<u32> = cps
                    .iter()
                    .copied()
                    .filter(|&c| !is_tone(c) && c != 0xFE0F)
                    .collect();
                if let Some(last_base) = groups.last_mut().and_then(|(_, list)| list.last_mut()) {
                    let base_plain: Vec<u32> = last_base
                        .emoji
                        .chars()
                        .map(|c| c as u32)
                        .filter(|&c| c != 0xFE0F)
                        .collect();
                    if base_plain == plain {
                        let uniq: HashSet<u32> = tones.into_iter().collect();
                        if uniq.len() == 1 {
                            last_base.variants.push(emoji);
                        }
                    }
                }
            }
            continue;
        }

        if let Some((_, list)) = groups.last_mut() {
            list.push(BaseEmoji {
                emoji,
                english,
                variants: Vec::new(),
            });
            has_base = true;
        }
    }

    let mut lines: Vec<String> = Vec::new();
    for (group, emojis) in &groups {
        if group == "Component" {
            continue;
        }
        lines.push(format!("# {group}"));
        for item in emojis {
            let key = item.emoji.replace('\u{FE0F}', "");
            let mut row: Vec<String> = Vec::with_capacity(8);
            row.push(item.emoji.clone());
            for (names, _) in &langs {
                row.push(
                    names
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| item.english.clone()),
                );
            }
            if item.variants.len() == 5 {
                row.push(item.variants.join(" "));
            } else {
                row.push(String::new());
            }
            for (lang_idx, (_, keys)) in langs.iter().enumerate() {
                let name = &row[1 + lang_idx];
                let joined = keys
                    .get(&key)
                    .map(|ks| {
                        ks.iter()
                            .filter(|k| *k != name)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("|")
                    })
                    .unwrap_or_default();
                row.push(joined);
            }
            let joined_row = row.join("\t");
            lines.push(joined_row.trim_end_matches('\t').to_string());
        }
    }

    lines.push("# ASCII".to_string());
    for line in ascii_faces.lines() {
        if !line.starts_with('#') {
            lines.push(line.to_string());
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

pub fn run_cli(args: &[String]) -> Result<(), String> {
    if args.len() != 9 {
        return Err(
            "usage: sebtype-data emoji OUTPUT EMOJI_TEST ANN_EN DERIVED_EN ANN_ZH DERIVED_ZH ANN_JA DERIVED_JA ASCII"
                .to_string(),
        );
    }
    let read = |p: &str| {
        fs::read_to_string(p).map_err(|e| format!("failed to read {p}: {e}"))
    };
    let out_text = generate_emoji_text(
        &read(&args[1])?,
        &read(&args[2])?,
        &read(&args[3])?,
        &read(&args[4])?,
        &read(&args[5])?,
        &read(&args[6])?,
        &read(&args[7])?,
        &read(&args[8])?,
    )?;
    let out_path = Path::new(&args[0]);
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create_dir_all({}): {e}", parent.display()))?;
        }
    }
    fs::write(out_path, out_text.as_bytes())
        .map_err(|e| format!("failed to write {}: {e}", out_path.display()))
}
