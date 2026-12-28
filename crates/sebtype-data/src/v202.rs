//! Reads and writes AOSP LatinIME static binary dictionaries (format 202, `main_xx.dict` / `en_US.dict`).
//! Ported node-for-node from `data/en-dict/v202.py`.

use std::collections::BTreeMap;
use std::fs;

pub const MAGIC: [u8; 4] = [0x9B, 0xC1, 0x3A, 0xFE];
pub const VERSION: u16 = 202;

pub const F_MULTI: u8 = 0x20;
pub const F_TERMINAL: u8 = 0x10;
pub const F_SHORTCUT: u8 = 0x08;
pub const F_BIGRAM: u8 = 0x04;
pub const F_NOT_A_WORD: u8 = 0x02;
pub const F_OFFENSIVE: u8 = 0x01;
pub const END: u8 = 0x1F;
pub const MAX_WORD_LENGTH: usize = 48;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WordEntry {
    pub freq: u8,
    pub not_a_word: bool,
    pub offensive: bool,
    pub shortcuts: Vec<(String, u8)>,
}

fn push_raw_char(buf: &mut Vec<u8>, c: char) {
    let o = c as u32;
    if (0x20..=0xFF).contains(&o) {
        buf.push(o as u8);
    } else {
        buf.push(((o >> 16) & 0xFF) as u8);
        buf.push(((o >> 8) & 0xFF) as u8);
        buf.push((o & 0xFF) as u8);
    }
}

fn raw_char_len(c: char) -> usize {
    let o = c as u32;
    if (0x20..=0xFF).contains(&o) {
        1
    } else {
        3
    }
}

fn push_raw_string(buf: &mut Vec<u8>, s: &str) {
    for c in s.chars() {
        push_raw_char(buf, c);
    }
    buf.push(END);
}

fn read_char(data: &[u8], pos: usize, table: &[char]) -> Result<(char, usize), String> {
    let b = *data
        .get(pos)
        .ok_or_else(|| format!("v202: unexpected EOF at {pos}"))?;
    if b < 0x20 {
        let b1 = *data
            .get(pos + 1)
            .ok_or_else(|| format!("v202: truncated 3-byte char at {pos}"))?;
        let b2 = *data
            .get(pos + 2)
            .ok_or_else(|| format!("v202: truncated 3-byte char at {pos}"))?;
        let cp = ((b as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        let ch = char::from_u32(cp)
            .ok_or_else(|| format!("v202: invalid code point {cp:#x} at {pos}"))?;
        Ok((ch, pos + 3))
    } else {
        let idx = (b - 0x20) as usize;
        let ch = if idx < table.len() {
            table[idx]
        } else {
            char::from(b)
        };
        Ok((ch, pos + 1))
    }
}

fn read_string(data: &[u8], mut pos: usize, table: &[char]) -> Result<(String, usize), String> {
    let mut out = String::new();
    loop {
        let b = *data
            .get(pos)
            .ok_or_else(|| format!("v202: unterminated string at {pos}"))?;
        if b == END {
            return Ok((out, pos + 1));
        }
        let (c, next_pos) = read_char(data, pos, table)?;
        out.push(c);
        pos = next_pos;
    }
}

fn read_be_uint(data: &[u8], pos: usize, size: usize) -> Result<usize, String> {
    let slice = data
        .get(pos..pos + size)
        .ok_or_else(|| format!("v202: truncated {size}-byte int at {pos}"))?;
    let mut v = 0usize;
    for &b in slice {
        v = (v << 8) | (b as usize);
    }
    Ok(v)
}

/// Decoded format-202 binary dictionary: `(header attributes in file order, word map)`.
pub type DecodedDict = (Vec<(String, String)>, BTreeMap<String, WordEntry>);

/// Generous upper bound on node-array visits during [`decode`] to guard against
/// malformed exponential DAGs without rejecting valid shared-tail dictionaries.
const MAX_DECODE_VISITS: usize = 50_000_000;

/// Decodes a format-202 binary dictionary.
/// Returns `(header attributes in file order, word map)`.
pub fn decode(data: &[u8]) -> Result<DecodedDict, String> {
    decode_with_limit(data, MAX_DECODE_VISITS)
}

fn decode_with_limit(data: &[u8], max_visits: usize) -> Result<DecodedDict, String> {
    if data.len() < 12 || data[..4] != MAGIC {
        return Err("not a binary dictionary".to_string());
    }
    let ver = u16::from_be_bytes([data[4], data[5]]);
    if ver != VERSION {
        return Err(format!("not format 202 (got {ver})"));
    }
    let header_size = u32::from_be_bytes([data[8], data[9], data[10], data[11]]) as usize;
    if header_size > data.len() || header_size < 12 {
        return Err(format!("invalid header size {header_size}"));
    }

    let mut attrs: Vec<(String, String)> = Vec::new();
    let mut pos = 12usize;
    while pos < header_size {
        let (k, next_pos) = read_string(data, pos, &[])?;
        let (v, next_pos) = read_string(data, next_pos, &[])?;
        attrs.push((k, v));
        pos = next_pos;
    }

    let mut table: Vec<char> = Vec::new();
    if let Some(idx) = attrs.iter().position(|(k, _)| k == "codePointTable") {
        let (_, t) = attrs.remove(idx);
        table = t.chars().collect();
    }

    let body = &data[header_size..];
    let mut words: BTreeMap<String, WordEntry> = BTreeMap::new();
    let mut stack: Vec<(usize, String)> = vec![(0, String::new())];
    let mut visited_count = 0usize;

    while let Some((mut p, prefix)) = stack.pop() {
        visited_count += 1;
        if visited_count > max_visits {
            return Err("v202 decode exceeded visit limit".to_string());
        }
        let b0 = *body
            .get(p)
            .ok_or_else(|| format!("v202: EOF reading node count at {p}"))?;
        p += 1;
        let count = if (b0 & 0x80) != 0 {
            let b1 = *body
                .get(p)
                .ok_or_else(|| format!("v202: EOF reading 2-byte node count at {p}"))?;
            p += 1;
            (((b0 & 0x7F) as usize) << 8) | (b1 as usize)
        } else {
            b0 as usize
        };

        for _ in 0..count {
            let flags = *body
                .get(p)
                .ok_or_else(|| format!("v202: EOF reading flags at {p}"))?;
            let (chars, next_p) = if (flags & F_MULTI) != 0 {
                read_string(body, p + 1, &table)?
            } else {
                let (c, np) = read_char(body, p + 1, &table)?;
                (c.to_string(), np)
            };
            p = next_p;
            let mut word = String::with_capacity(prefix.len() + chars.len());
            word.push_str(&prefix);
            word.push_str(&chars);

            let freq = if (flags & F_TERMINAL) != 0 {
                let f = *body
                    .get(p)
                    .ok_or_else(|| format!("v202: EOF reading freq at {p}"))?;
                p += 1;
                Some(f)
            } else {
                None
            };

            let off_size = (flags >> 6) as usize;
            if off_size != 0 {
                let rel = read_be_uint(body, p, off_size)?;
                if rel == 0 {
                    return Err(format!("v202: non-positive child offset at {p}"));
                }
                let child = p
                    .checked_add(rel)
                    .ok_or_else(|| format!("v202: child offset overflow at {p}"))?;
                stack.push((child, word.clone()));
                p = p
                    .checked_add(off_size)
                    .ok_or_else(|| format!("v202: offset overflow at {p}"))?;
            }

            let mut shortcuts = Vec::new();
            if (flags & F_SHORTCUT) != 0 {
                let sc_size = read_be_uint(body, p, 2)?;
                let end = p
                    .checked_add(sc_size)
                    .ok_or_else(|| format!("v202: shortcut size overflow at {p}"))?;
                p += 2;
                while p < end {
                    let sflags = *body
                        .get(p)
                        .ok_or_else(|| format!("v202: EOF reading shortcut flags at {p}"))?;
                    let (target, np) = read_string(body, p + 1, &[])?;
                    p = np;
                    shortcuts.push((target, sflags & 0x0F));
                }
            }
            if (flags & F_BIGRAM) != 0 {
                return Err(format!("bigrams are not supported ({word:?})"));
            }
            if let Some(f) = freq {
                words.insert(
                    word,
                    WordEntry {
                        freq: f,
                        not_a_word: (flags & F_NOT_A_WORD) != 0,
                        offensive: (flags & F_OFFENSIVE) != 0,
                        shortcuts,
                    },
                );
            }
        }
    }

    Ok((attrs, words))
}

struct TrieNode {
    chars: Vec<char>,
    word: Option<String>,
    children: Option<usize>,
    addr: usize,
    size: usize,
    head_size: usize,
    shortcuts_bytes: Vec<u8>,
}

struct TrieArray {
    nodes: Vec<TrieNode>,
    addr: usize,
    size: usize,
}

fn byte_size(offset: isize) -> usize {
    let a = offset.unsigned_abs();
    if a <= 0xFF {
        1
    } else if a <= 0xFFFF {
        2
    } else {
        3
    }
}

fn count_size(n: usize) -> usize {
    assert!(n <= 0x7FFF, "v202 array node count {n} exceeds 0x7FFF");
    if n <= 0x7F {
        1
    } else {
        2
    }
}

fn encode_shortcuts(sc: &[(String, u8)]) -> Vec<u8> {
    if sc.is_empty() {
        return Vec::new();
    }
    let mut body = Vec::new();
    for (i, (target, f)) in sc.iter().enumerate() {
        let flag = if i + 1 < sc.len() { 0x80u8 } else { 0u8 } | (*f & 0x0F);
        body.push(flag);
        push_raw_string(&mut body, target);
    }
    let total = (body.len() + 2) as u16;
    let mut out = Vec::with_capacity(body.len() + 2);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn build_trie_pre_order(
    words_chars: &[(Vec<char>, &String, &WordEntry)],
    prefix_len: usize,
    flat: &mut Vec<TrieArray>,
) -> usize {
    let arr_idx = flat.len();
    flat.push(TrieArray {
        nodes: Vec::new(),
        addr: 0,
        size: 0,
    });

    // `words_chars` is already sorted lexicographically by char sequence.
    let mut nodes: Vec<TrieNode> = Vec::new();
    let mut i = 0usize;
    while i < words_chars.len() {
        let first_ch = words_chars[i].0[prefix_len];
        let start = i;
        while i < words_chars.len() && words_chars[i].0[prefix_len] == first_ch {
            i += 1;
        }
        let group = &words_chars[start..i];
        // Common prefix between first and last element in sorted slice equals common prefix of whole group!
        let first_slice = &group[0].0;
        let last_slice = &group[group.len() - 1].0;
        let max_len = first_slice.len().min(last_slice.len());
        let mut common_len = prefix_len;
        while common_len < max_len && first_slice[common_len] == last_slice[common_len] {
            common_len += 1;
        }

        let chars = first_slice[prefix_len..common_len].to_vec();
        let (word_opt, sc_bytes, rest) = if group[0].0.len() == common_len {
            let entry = group[0].2;
            (
                Some(group[0].1.clone()),
                encode_shortcuts(&entry.shortcuts),
                &group[1..],
            )
        } else {
            (None, Vec::new(), group)
        };

        let chars_bytes: usize =
            chars.iter().map(|&c| raw_char_len(c)).sum::<usize>() + usize::from(chars.len() > 1);
        let head_size = 1 + chars_bytes + usize::from(word_opt.is_some());

        let children = if !rest.is_empty() {
            Some(build_trie_pre_order(rest, common_len, flat))
        } else {
            None
        };

        nodes.push(TrieNode {
            chars,
            word: word_opt,
            children,
            addr: 0,
            size: 0,
            head_size,
            shortcuts_bytes: sc_bytes,
        });
    }

    flat[arr_idx].nodes = nodes;
    arr_idx
}

/// Encodes `(attrs, words)` into a format-202 binary dictionary identical to AOSP makedict / `v202.py`.
pub fn encode(attrs: &[(String, String)], words: &BTreeMap<String, WordEntry>) -> Vec<u8> {
    let mut words_chars: Vec<(Vec<char>, &String, &WordEntry)> = words
        .iter()
        .filter_map(|(w, entry)| {
            let cs: Vec<char> = w.chars().collect();
            if !cs.is_empty() && cs.len() < MAX_WORD_LENGTH {
                Some((cs, w, entry))
            } else {
                None
            }
        })
        .collect();
    words_chars.sort_by(|a, b| a.0.cmp(&b.0));

    let mut flat: Vec<TrieArray> = Vec::new();
    build_trie_pre_order(&words_chars, 0, &mut flat);

    // Worst-case sizes first, then shrink addresses until nothing moves (computeAddresses).
    let mut offset = 0usize;
    for arr in &mut flat {
        arr.addr = offset;
        let mut pos = offset + count_size(arr.nodes.len());
        for n in &mut arr.nodes {
            n.size = n.head_size + 3 + n.shortcuts_bytes.len();
            n.addr = pos;
            pos += n.size;
        }
        arr.size = pos - offset;
        offset = pos;
    }

    let mut before: Vec<usize> = flat.iter().map(|a| a.addr).collect();
    let mut changed = true;
    while changed {
        changed = false;
        let mut start = 0usize;
        for a_idx in 0..flat.len() {
            let old_addr = before[a_idx];
            flat[a_idx].addr = start;
            let mut size = count_size(flat[a_idx].nodes.len());
            let node_count = flat[a_idx].nodes.len();
            for n_idx in 0..node_count {
                if start + size != flat[a_idx].nodes[n_idx].addr {
                    changed = true;
                }
                flat[a_idx].nodes[n_idx].addr = start + size;
                let mut node_size = flat[a_idx].nodes[n_idx].head_size;
                if let Some(target_idx) = flat[a_idx].nodes[n_idx].children {
                    let off = if before[target_idx] < old_addr {
                        flat[target_idx].addr as isize - (start + node_size + size) as isize
                    } else {
                        before[target_idx] as isize - (old_addr + node_size + size) as isize
                    };
                    node_size += byte_size(off);
                }
                node_size += flat[a_idx].nodes[n_idx].shortcuts_bytes.len();
                flat[a_idx].nodes[n_idx].size = node_size;
                size += node_size;
            }
            assert!(size <= flat[a_idx].size, "v202: array grew during layout");
            if size != flat[a_idx].size {
                flat[a_idx].size = size;
                changed = true;
            }
            start += size;
        }
        for (i, arr) in flat.iter().enumerate() {
            before[i] = arr.addr;
        }
    }

    let total_body = flat.last().map(|a| a.addr + a.size).unwrap_or(0);
    let mut body = Vec::with_capacity(total_body);
    for a_idx in 0..flat.len() {
        let arr = &flat[a_idx];
        assert_eq!(body.len(), arr.addr);
        let n_nodes = arr.nodes.len();
        if count_size(n_nodes) == 2 {
            body.extend_from_slice(&((n_nodes as u16) | 0x8000).to_be_bytes());
        } else {
            body.push(n_nodes as u8);
        }
        for n in &arr.nodes {
            assert_eq!(body.len(), n.addr);
            let child_off = n
                .children
                .map(|c_idx| flat[c_idx].addr as isize - (n.addr + n.head_size) as isize);
            let entry = n.word.as_ref().map(|w| &words[w]);
            let mut flags = 0u8;
            if n.chars.len() > 1 {
                flags |= F_MULTI;
            }
            if let Some(e) = entry {
                flags |= F_TERMINAL;
                if !e.shortcuts.is_empty() {
                    flags |= F_SHORTCUT;
                }
                if e.not_a_word {
                    flags |= F_NOT_A_WORD;
                }
                if e.offensive {
                    flags |= F_OFFENSIVE;
                }
            }
            if let Some(off) = child_off {
                flags |= (byte_size(off) as u8) << 6;
            }
            body.push(flags);
            for &c in &n.chars {
                push_raw_char(&mut body, c);
            }
            if n.chars.len() > 1 {
                body.push(END);
            }
            if let Some(e) = entry {
                body.push(e.freq);
            }
            if let Some(off) = child_off {
                let sz = byte_size(off);
                assert!(off >= 0, "v202: negative child offset {off}");
                let u = off as usize;
                for shift in (0..sz).rev() {
                    body.push(((u >> (shift * 8)) & 0xFF) as u8);
                }
            }
            body.extend_from_slice(&n.shortcuts_bytes);
        }
    }

    let mut header = Vec::new();
    header.extend_from_slice(&MAGIC);
    header.extend_from_slice(&VERSION.to_be_bytes());
    header.extend_from_slice(&[0u8; 2]);
    header.extend_from_slice(&[0u8; 4]);
    for (k, v) in attrs {
        push_raw_string(&mut header, k);
        push_raw_string(&mut header, v);
    }
    let header_len = header.len() as u32;
    header[8..12].copy_from_slice(&header_len.to_be_bytes());

    header.extend_from_slice(&body);
    header
}

pub fn run_cli(args: &[String]) -> Result<(), String> {
    if args.len() != 2 || !matches!(args[0].as_str(), "roundtrip" | "stats" | "dump-json") {
        return Err("usage: sebtype-data v202 <roundtrip|stats|dump-json> <DICT_PATH>".to_string());
    }
    let data = fs::read(&args[1]).map_err(|e| format!("read({}): {e}", args[1]))?;
    let (attrs, words) = decode(&data)?;
    if args[0] == "stats" {
        println!(
            "v202 dict: {} bytes, {} attrs, {} words",
            data.len(),
            attrs.len(),
            words.len()
        );
        for (k, v) in &attrs {
            println!("  {k}={v}");
        }
        return Ok(());
    }
    if args[0] == "dump-json" {
        let mut obj = serde_json::Map::with_capacity(words.len());
        for (w, e) in words {
            let sc: Vec<serde_json::Value> = e
                .shortcuts
                .into_iter()
                .map(|(t, f)| serde_json::json!([t, f]))
                .collect();
            obj.insert(
                w,
                serde_json::json!([e.freq, e.not_a_word, e.offensive, sc]),
            );
        }
        let stdout = std::io::stdout();
        let mut lock = std::io::BufWriter::new(stdout.lock());
        serde_json::to_writer(&mut lock, &serde_json::Value::Object(obj))
            .map_err(|e| format!("v202 dump-json write failed: {e}"))?;
        return Ok(());
    }
    let reencoded = encode(&attrs, &words);
    if reencoded != data {
        return Err(format!(
            "v202 roundtrip mismatch for {}: original {} bytes, reencoded {} bytes",
            args[1],
            data.len(),
            reencoded.len()
        ));
    }
    println!(
        "PASS v202 roundtrip: {} ({} bytes, {} words)",
        args[1],
        data.len(),
        words.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&MAGIC);
        buf.extend_from_slice(&VERSION.to_be_bytes());
        buf.extend_from_slice(&[0u8; 2]);
        buf.extend_from_slice(&12u32.to_be_bytes());
        buf
    }

    #[test]
    fn decode_rejects_zero_child_offset_allows_shared_dag_and_enforces_visit_limit() {
        // (a) Node array at 0 with 1 node ('a'), 1-byte child offset = 0.
        let mut zero_rel = header();
        zero_rel.extend_from_slice(&[1, 0x40, b'a', 0x00]);
        assert!(decode(&zero_rel).is_err());

        // (b) Valid 8-level shared-tail diamond DAG (72 bytes, 511 visits, 256 words).
        let mut diamond = header();
        for _ in 0..8 {
            diamond.extend_from_slice(&[2, 0x40, b'a', 4, 0x40, b'b', 1]);
        }
        diamond.extend_from_slice(&[1, F_TERMINAL, b'x', 100]);
        let (_, words) = decode(&diamond).expect("valid shared-tail diamond must decode");
        assert_eq!(words.len(), 256);

        // (c) Explicit visit limit rejects the DAG with a clear resource-limit error.
        let err = decode_with_limit(&diamond, 100).unwrap_err();
        assert_eq!(err, "v202 decode exceeded visit limit");
    }
}
