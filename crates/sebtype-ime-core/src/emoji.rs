//! Emoji catalog parser, English word→emoji index, multilingual search ranking,
//! and recents/skin-tone helpers extracted from `Emoji.kt` (#53 B1).

use std::collections::HashMap;

/// The last group in `assets/emoji/emoji.txt`: ASCII emoticons (wider cells, no `hasGlyph` check).
pub const FACES_GROUP: &str = "ASCII";

/// Maximum number of search results returned by [`EmojiCatalog::search`] and [`search_direct`].
pub const SEARCH_LIMIT: usize = 30;

/// Maximum number of recent emoji remembered.
pub const RECENT_MAX: usize = 32;

/// A single emoji or ASCII face entry parsed from `assets/emoji/emoji.txt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmojiItem {
    pub text: String,
    /// Localized CLDR names in `[en, zh, ja]` order.
    pub names: [String; 3],
    pub tones: Vec<String>,
    /// Deduplicated lowercased names + keywords in all three languages.
    pub keys: Vec<String>,
    pub face: bool,
}

/// A Unicode emoji category group (or `ASCII` faces).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmojiGroup {
    pub name: String,
    pub items: Vec<EmojiItem>,
}

/// Candidate entry for English word→emoji suggestion lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameCandidate {
    pub text: String,
    pub face: bool,
}

#[derive(Debug, Clone)]
struct NameEntry {
    text: String,
    face: bool,
    fallback: Option<Box<NameEntry>>,
}

/// Lightweight cold-start English name → emoji index (`Emoji.byName`).
#[derive(Debug, Default, Clone)]
pub struct NameIndex {
    entries: HashMap<String, NameEntry>,
}

impl NameIndex {
    /// Parses only the first two TSV columns of `emoji.txt` (emoji + English CLDR name)
    /// without allocating picker groups or keywords.
    pub fn parse(content: &str) -> Self {
        let mut entries: HashMap<String, NameEntry> = HashMap::with_capacity(2560);
        let mut in_faces = false;
        for line in content.lines() {
            if let Some(rest) = line.strip_prefix("# ") {
                in_faces = rest == FACES_GROUP;
                continue;
            }
            let Some(t1) = line.find('\t') else {
                continue;
            };
            if t1 == 0 {
                continue;
            }
            let rest = &line[t1 + 1..];
            let Some(rel_t2) = rest.find('\t') else {
                continue;
            };
            if rel_t2 == 0 {
                continue;
            }
            let emoji = &line[..t1];
            let en_name = rest[..rel_t2].to_lowercase();
            match entries.get_mut(&en_name) {
                None => {
                    entries.insert(
                        en_name,
                        NameEntry {
                            text: emoji.to_owned(),
                            face: in_faces,
                            fallback: None,
                        },
                    );
                }
                Some(existing) if existing.fallback.is_none() => {
                    existing.fallback = Some(Box::new(NameEntry {
                        text: emoji.to_owned(),
                        face: in_faces,
                        fallback: None,
                    }));
                }
                Some(_) => {}
            }
        }
        Self { entries }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns ordered candidate emojis for `word` (`word` first, then `"<word> face"`,
    /// following fallback links). The caller selects the first candidate with `face || hasGlyph(text)`.
    pub fn candidates_for_word(&self, word: &str) -> Vec<NameCandidate> {
        let w = word.to_lowercase();
        let mut out = Vec::with_capacity(4);
        let mut push_chain = |mut cur: Option<&NameEntry>| {
            while let Some(e) = cur {
                out.push(NameCandidate {
                    text: e.text.clone(),
                    face: e.face,
                });
                cur = e.fallback.as_deref();
            }
        };
        push_chain(self.entries.get(&w));
        let face_key = format!("{w} face");
        push_chain(self.entries.get(&face_key));
        out
    }

    /// Resolves the best emoji for `word` using a glyph-support predicate (for native tests).
    pub fn lookup_word(
        &self,
        word: &str,
        mut supports_glyph: impl FnMut(&str) -> bool,
    ) -> Option<String> {
        for cand in self.candidates_for_word(word) {
            if cand.face || supports_glyph(&cand.text) {
                return Some(cand.text);
            }
        }
        None
    }
}

/// Full parsed emoji catalog with optional per-item glyph support mask for search filtering.
#[derive(Debug, Default, Clone)]
pub struct EmojiCatalog {
    pub groups: Vec<EmojiGroup>,
    /// Flat index of `(group_idx, item_idx)` for every item in order.
    flat: Vec<(usize, usize)>,
    /// Optional glyph support mask aligned 1:1 with `flat`; `None` means all items supported.
    supported: Option<Vec<bool>>,
}

impl EmojiCatalog {
    /// Parses the full `assets/emoji/emoji.txt` catalog.
    pub fn parse(content: &str) -> Self {
        let mut groups = Vec::new();
        let mut items = Vec::new();
        let mut name = String::new();

        for line in content.lines() {
            if let Some(heading) = line.strip_prefix("# ") {
                if !items.is_empty() {
                    groups.push(EmojiGroup {
                        name: std::mem::take(&mut name),
                        items: std::mem::take(&mut items),
                    });
                }
                name.clear();
                name.push_str(heading);
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 4 {
                continue;
            }
            let face = name == FACES_GROUP;
            let text = fields[0].to_owned();
            let names = [
                fields[1].to_owned(),
                fields[2].to_owned(),
                fields[3].to_owned(),
            ];
            let tones: Vec<String> = fields
                .get(4)
                .map(|s| {
                    s.split(' ')
                        .filter(|p| !p.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();

            let mut keys = Vec::new();
            for n in &names {
                let low = n.to_lowercase();
                if !keys.contains(&low) {
                    keys.push(low);
                }
            }
            for col in fields.iter().skip(5) {
                for kw in col.split('|').filter(|k| !k.is_empty()) {
                    let low = kw.to_lowercase();
                    if !keys.contains(&low) {
                        keys.push(low);
                    }
                }
            }

            items.push(EmojiItem {
                text,
                names,
                tones,
                keys,
                face,
            });
        }
        if !items.is_empty() {
            groups.push(EmojiGroup { name, items });
        }

        let mut flat = Vec::new();
        for (gi, g) in groups.iter().enumerate() {
            for ii in 0..g.items.len() {
                flat.push((gi, ii));
            }
        }

        Self {
            groups,
            flat,
            supported: None,
        }
    }

    pub fn total_items(&self) -> usize {
        self.flat.len()
    }

    /// Sets per-item font glyph support (aligned with flat item order).
    pub fn set_glyph_support(&mut self, mask: Vec<bool>) {
        self.supported = Some(mask);
    }

    /// Searches all supported items by `query`: exact match (0), prefix match (1), contains (2),
    /// preserving Unicode group order within each rank, up to [`SEARCH_LIMIT`] results.
    /// Returns flat item indices into this catalog.
    pub fn search_indices(&self, query: &str) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        let mut ranked: Vec<(usize, u8)> = Vec::new();
        for (flat_idx, &(gi, ii)) in self.flat.iter().enumerate() {
            if let Some(mask) = &self.supported {
                if !mask.get(flat_idx).copied().unwrap_or(false) {
                    continue;
                }
            }
            let item = &self.groups[gi].items[ii];
            if let Some(rank) = match_rank(&item.keys, &q) {
                ranked.push((flat_idx, rank));
            }
        }
        ranked.sort_by_key(|&(_, rank)| rank);
        ranked
            .into_iter()
            .take(SEARCH_LIMIT)
            .map(|(idx, _)| idx)
            .collect()
    }

    /// Encodes the catalog into a compact little-endian byte stream for single-call JNI transfer.
    ///
    /// Search keys stay exclusively in Rust (production search runs in [`EmojiCatalog::search_indices`]),
    /// avoiding ~30k duplicate Kotlin `String` allocations when opening the Emoji picker.
    ///
    /// Format:
    /// - `group_count: u32`
    /// - For each group:
    ///   - `name`: `u16` len + UTF-8
    ///   - `item_count: u32`
    ///   - For each item:
    ///     - `face: u8`
    ///     - `text`: `u16` len + UTF-8
    ///     - `name_en`, `name_zh`, `name_ja`: each `u16` len + UTF-8
    ///     - `tone_count: u16` + each `tone` (`u16` len + UTF-8)
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.flat.len() * 48);
        out.extend_from_slice(&(self.groups.len() as u32).to_le_bytes());
        for g in &self.groups {
            push_str_u16(&mut out, &g.name);
            out.extend_from_slice(&(g.items.len() as u32).to_le_bytes());
            for item in &g.items {
                out.push(item.face as u8);
                push_str_u16(&mut out, &item.text);
                for n in &item.names {
                    push_str_u16(&mut out, n);
                }
                out.extend_from_slice(&(item.tones.len() as u16).to_le_bytes());
                for t in &item.tones {
                    push_str_u16(&mut out, t);
                }
            }
        }
        out
    }
}

fn push_str_u16(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(bytes);
}

#[inline]
fn match_rank(keys: &[String], q: &str) -> Option<u8> {
    if keys.iter().any(|k| k == q) {
        Some(0)
    } else if keys.iter().any(|k| k.starts_with(q)) {
        Some(1)
    } else if keys.iter().any(|k| k.contains(q)) {
        Some(2)
    } else {
        None
    }
}

/// Searches an ad-hoc list of item key sets (each item represented as lowercased keys).
/// Returns matching indices into `item_keys`, ranked exact < prefix < contains, max 30.
pub fn search_direct(item_keys: &[Vec<String>], query: &str) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    let mut ranked: Vec<(usize, u8)> = Vec::new();
    for (idx, keys) in item_keys.iter().enumerate() {
        if let Some(rank) = match_rank(keys, &q) {
            ranked.push((idx, rank));
        }
    }
    ranked.sort_by_key(|&(_, rank)| rank);
    ranked
        .into_iter()
        .take(SEARCH_LIMIT)
        .map(|(idx, _)| idx)
        .collect()
}

/// Decodes a packed ad-hoc key-list buffer for JNI `emojiSearchDirect`:
/// `[item_count: u32, for each item: key_count: u16, for each key: u16 byte_len + utf8]`.
pub fn decode_packed_keys(bytes: &[u8]) -> Option<Vec<Vec<String>>> {
    let mut pos = 0usize;
    let read_u32 = |pos: &mut usize| -> Option<u32> {
        let end = pos.checked_add(4)?;
        let s = bytes.get(*pos..end)?;
        *pos = end;
        Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };
    let read_u16 = |pos: &mut usize| -> Option<u16> {
        let end = pos.checked_add(2)?;
        let s = bytes.get(*pos..end)?;
        *pos = end;
        Some(u16::from_le_bytes([s[0], s[1]]))
    };
    let item_count = read_u32(&mut pos)? as usize;
    if item_count > (bytes.len() - pos) / 2 {
        return None;
    }
    let mut items = Vec::with_capacity(item_count);
    for _ in 0..item_count {
        let key_count = read_u16(&mut pos)? as usize;
        if key_count > (bytes.len() - pos) / 2 {
            return None;
        }
        let mut keys = Vec::with_capacity(key_count);
        for _ in 0..key_count {
            let len = read_u16(&mut pos)? as usize;
            let end = pos.checked_add(len)?;
            let raw = bytes.get(pos..end)?;
            pos = end;
            let s = std::str::from_utf8(raw).ok()?;
            keys.push(s.to_owned());
        }
        items.push(keys);
    }
    Some(items)
}

/// Parses newline-separated recent emoji storage.
pub fn parse_recents(raw: &str) -> Vec<String> {
    raw.split('\n')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Updates recent emoji list: places `used` first, deduplicates, truncates to `max`, joins with `\n`.
pub fn update_recents(existing_raw: &str, used: &str, max: usize) -> String {
    let mut list = Vec::with_capacity(max.min(64));
    if !used.is_empty() && max > 0 {
        list.push(used);
    }
    for entry in existing_raw.split('\n') {
        if list.len() >= max {
            break;
        }
        if !entry.is_empty() && entry != used {
            list.push(entry);
        }
    }
    list.join("\n")
}

/// Returns the remembered skin-tone variant for `base`, or `base` itself when absent/empty.
pub fn resolve_tone<'a>(base: &'a str, saved: Option<&'a str>) -> &'a str {
    match saved {
        Some(s) if !s.is_empty() => s,
        _ => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn emoji_fixture() -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../android/app/src/main/assets/emoji/emoji.txt");
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
    }

    #[test]
    fn parses_real_emoji_fixture_and_searches_multilingual() {
        let raw = emoji_fixture();
        let catalog = EmojiCatalog::parse(&raw);
        assert!(catalog.groups.len() >= 9, "expected Unicode groups + ASCII");
        assert_eq!(catalog.groups.last().unwrap().name, FACES_GROUP);
        assert!(catalog.total_items() > 1500);

        let en_hits = catalog.search_indices("cat");
        assert!(!en_hits.is_empty());
        assert!(en_hits.len() <= SEARCH_LIMIT);

        let zh_hits = catalog.search_indices("微笑");
        assert!(!zh_hits.is_empty());

        let ja_hits = catalog.search_indices("笑顔");
        assert!(!ja_hits.is_empty());

        let encoded = catalog.encode();
        assert!(encoded.len() > 10_000);
    }

    #[test]
    fn name_index_matches_emoji_test_fallbacks_and_ascii_faces() {
        let sample = "\
# Smileys & Emotion
🐈\tcat\t猫\t猫
🐱\tcat face\t猫脸\t猫の顔
🫥\tdotted\t虚线\t点線
😵\tdizzy\t晕\tめまい
# ASCII
<3\theart\t爱心\tハート
;)\twink\t眨眼\tウインク
:(\tsad face\t伤心\t悲しい
¯\\_(ツ)_/¯\tshrug\t耸肩\t肩をすくめる
(@_@)\tdizzy\t晕\t目が回る
";
        let index = NameIndex::parse(sample);
        let checked = std::cell::RefCell::new(Vec::new());
        let mut supports = |g: &str| {
            checked.borrow_mut().push(g.to_owned());
            g != "🐈" && g != "😵" && g != "🫥"
        };

        assert_eq!(
            index.lookup_word("Heart", &mut supports).as_deref(),
            Some("<3")
        );
        assert_eq!(
            index.lookup_word("wink", &mut supports).as_deref(),
            Some(";)")
        );
        assert_eq!(
            index.lookup_word("sad", &mut supports).as_deref(),
            Some(":(")
        );
        assert_eq!(
            index.lookup_word("shrug", &mut supports).as_deref(),
            Some("¯\\_(ツ)_/¯")
        );
        assert!(
            checked.borrow().is_empty(),
            "ASCII faces must bypass glyph check"
        );

        assert_eq!(
            index.lookup_word("cat", &mut supports).as_deref(),
            Some("🐱")
        );
        assert_eq!(
            index.lookup_word("dizzy", &mut supports).as_deref(),
            Some("(@_@)")
        );
        assert_eq!(index.lookup_word("dotted", &mut supports), None);
    }

    #[test]
    fn search_ranking_and_recents_and_tones() {
        let items = vec![
            vec!["shaking face".into(), "scatter".into()], // contains "cat" -> rank 2
            vec!["cat face".into(), "cat".into()],         // exact "cat" -> rank 0
            vec!["cat".into(), "pet".into()],              // exact "cat" -> rank 0
            vec!["red heart".into(), "红心".into(), "爱".into()],
        ];
        assert_eq!(search_direct(&items, "Cat"), vec![1, 2, 0]);
        assert_eq!(search_direct(&items, "红心"), vec![3]);
        assert_eq!(search_direct(&items, "爱"), vec![3]);
        assert!(search_direct(&items, "dog").is_empty());

        let updated = update_recents("😀\n🐱\n❤️", "🐱", 3);
        assert_eq!(updated, "🐱\n😀\n❤️");
        let capped = update_recents("a\nb\nc", "d", 3);
        assert_eq!(capped, "d\na\nb");
        assert_eq!(parse_recents(&capped), vec!["d", "a", "b"]);
        assert_eq!(resolve_tone("👍", Some("👍🏽")), "👍🏽");
        assert_eq!(resolve_tone("👍", None), "👍");
    }

    #[test]
    fn decode_packed_keys_rejects_truncated_and_oversized_counts() {
        // Valid buffer: 1 item, 1 key "hi".
        let mut valid = Vec::new();
        valid.extend_from_slice(&1u32.to_le_bytes());
        valid.extend_from_slice(&1u16.to_le_bytes());
        valid.extend_from_slice(&2u16.to_le_bytes());
        valid.extend_from_slice(b"hi");
        assert_eq!(decode_packed_keys(&valid), Some(vec![vec!["hi".into()]]));

        // Empty and truncated headers.
        assert_eq!(decode_packed_keys(&[]), None);
        assert_eq!(decode_packed_keys(&[1, 0, 0]), None);

        // Oversized item_count (must fail before Vec::with_capacity).
        assert_eq!(decode_packed_keys(&u32::MAX.to_le_bytes()), None);
        let mut too_many_items = Vec::new();
        too_many_items.extend_from_slice(&2u32.to_le_bytes());
        too_many_items.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(decode_packed_keys(&too_many_items), None);

        // Oversized key_count (must fail before Vec::with_capacity).
        let mut too_many_keys = Vec::new();
        too_many_keys.extend_from_slice(&1u32.to_le_bytes());
        too_many_keys.extend_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(decode_packed_keys(&too_many_keys), None);

        // Truncated key payload.
        let mut truncated_key = Vec::new();
        truncated_key.extend_from_slice(&1u32.to_le_bytes());
        truncated_key.extend_from_slice(&1u16.to_le_bytes());
        truncated_key.extend_from_slice(&10u16.to_le_bytes());
        truncated_key.extend_from_slice(b"hi");
        assert_eq!(decode_packed_keys(&truncated_key), None);
    }
}
