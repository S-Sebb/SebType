//! Shared pure-Rust logic for SebType's Linux (`setup-ime.sh`) and Windows (`setup.ps1`)
//! account setup, backup, config patching, migration, and undo workflows (#870 Phase 2).
//!
//! Kept platform-independent so every state machine, parser, rewriter, planner, and
//! backup/restore helper compiles and runs unit tests on both Linux and Windows CI.

use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

// ============================================================================
// Shared backup / timestamp / filesystem utilities
// ============================================================================

/// Current local timestamp formatted as `YYYYMMDD-HHMMSS` for backup folders.
pub fn timestamp_now() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

/// Finds the lexicographically oldest backup folder under `backups_dir` containing `name`
/// (matching regular files and symlinks, including dangling symlinks).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn oldest_backup_file(backups_dir: &Path, name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(backups_dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    for dir in dirs {
        let candidate = dir.join(name);
        if let Ok(meta) = fs::symlink_metadata(&candidate) {
            if meta.is_file() || meta.file_type().is_symlink() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Computes the archive destination for `backups_dir` after `--undo-all`, appending `_2`, `_3`, ...
/// if the path already exists.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn next_archive_path(backups_dir: &Path, stamp: &str) -> PathBuf {
    let base = format!("{}-until-{stamp}", backups_dir.display());
    let first = PathBuf::from(&base);
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let mut i = 2u32;
    loop {
        let candidate = PathBuf::from(format!("{base}_{i}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
        i += 1;
    }
}

/// Removes `dir` if it exists and contains no entries.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn remove_dir_if_empty(dir: &Path) -> io::Result<bool> {
    if !dir.is_dir() {
        return Ok(false);
    }
    if fs::read_dir(dir)?.next().is_none() {
        fs::remove_dir(dir)?;
        return Ok(true);
    }
    Ok(false)
}

/// Recursively copies `src` directory into `dst`.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Moves `src` to `dst`, falling back to recursive copy + remove across filesystems.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn move_path(src: &Path, dst: &Path) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            if src.is_dir() {
                copy_dir_recursive(src, dst)?;
                fs::remove_dir_all(src)
            } else {
                fs::copy(src, dst)?;
                fs::remove_file(src)
            }
        }
    }
}

// ============================================================================
// Linux config parsing, rewriting, scanning, and migration helpers
// ============================================================================

/// Returns true when `line` sets a global `*_IM_MODULE=...` (optionally prefixed with `export`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn im_module_line(line: &str) -> bool {
    let l = line.trim_start();
    let l = l
        .strip_prefix("export")
        .filter(|r| r.starts_with(char::is_whitespace))
        .map_or(l, str::trim_start);
    l.split_once('=').is_some_and(|(name, _)| {
        name.strip_suffix("_IM_MODULE").is_some_and(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
    })
}

/// Returns true for standalone `XMODIFIERS=@im=fcitx` (or `fcitx5`, optionally exported/quoted,
/// with optional `;` / `; export XMODIFIERS` or `# comment`), rejecting command prefixes such as
/// `XMODIFIERS=@im=fcitx some-app`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn stale_fcitx_xmodifiers_line(line: &str) -> bool {
    let l = line.trim_start();
    let l = l
        .strip_prefix("export")
        .filter(|r| r.starts_with(char::is_whitespace))
        .map_or(l, str::trim_start);
    let Some(rest) = l.strip_prefix("XMODIFIERS=") else {
        return false;
    };
    let (quote, rest) = match rest.as_bytes().first() {
        Some(b'"') => (Some('"'), &rest[1..]),
        Some(b'\'') => (Some('\''), &rest[1..]),
        _ => (None, rest),
    };
    let Some(after) = rest
        .strip_prefix("@im=fcitx5")
        .or_else(|| rest.strip_prefix("@im=fcitx"))
    else {
        return false;
    };
    let after = match quote {
        Some(q) => match after.strip_prefix(q) {
            Some(a) => a,
            None => return false,
        },
        None => after,
    };
    let mut tail = after.trim_start();
    if let Some(after_semi) = tail.strip_prefix(';') {
        tail = after_semi.trim_start();
        if let Some(after_export) = tail
            .strip_prefix("export")
            .filter(|r| r.starts_with(char::is_whitespace))
        {
            if let Some(after_var) = after_export.trim_start().strip_prefix("XMODIFIERS") {
                if after_var.is_empty()
                    || after_var.starts_with(char::is_whitespace)
                    || after_var.starts_with(';')
                    || after_var.starts_with('#')
                {
                    tail = after_var.trim_start();
                    if let Some(s) = tail.strip_prefix(';') {
                        tail = s.trim_start();
                    }
                }
            }
        }
    }
    tail.is_empty() || tail.starts_with('#')
}

/// Scans an environment file's contents for global `*_IM_MODULE=` lines and (when `check_xmod` is
/// true) stale Fcitx `XMODIFIERS=` lines, returning `path:lineno:raw_line` strings matching grep.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn scan_env_text(path: &Path, text: &str, check_xmod: bool) -> (Vec<String>, Vec<String>) {
    let mut im_hits = Vec::new();
    let mut xmod_hits = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let lineno = idx + 1;
        if im_module_line(line) {
            im_hits.push(format!("{}:{lineno}:{line}", path.display()));
        }
        if check_xmod && stale_fcitx_xmodifiers_line(line) {
            xmod_hits.push(format!("{}:{lineno}:{line}", path.display()));
        }
    }
    (im_hits, xmod_hits)
}

/// True when `text` contains only SebType 0.5.x's generated `XMODIFIERS=@im=sebtype` line
/// (ignoring blank lines and `#` comments).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn is_sebtype_legacy_imfile_text(text: &str) -> bool {
    let non_empty: Vec<&str> = text
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            !t.is_empty() && !t.starts_with('#')
        })
        .collect();
    non_empty == ["XMODIFIERS=@im=sebtype"]
}

/// True when `text` is managed/generated by SebType (either carries `# Managed by SebType` or
/// contains only SebType's two generated environment lines).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn is_sebtype_imfile_text(text: &str) -> bool {
    if text.lines().any(|l| l == "# Managed by SebType") {
        return true;
    }
    let non_empty: Vec<&str> = text
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            !t.is_empty() && !t.starts_with('#')
        })
        .collect();
    non_empty == ["XMODIFIERS=@im=sebtype", "IBUS_USE_PORTAL=1"]
        || non_empty == ["IBUS_USE_PORTAL=1", "XMODIFIERS=@im=sebtype"]
}

/// Extracts the first `XMODIFIERS=...` value from an environment file (stripping quotes and
/// trailing whitespace-separated tokens).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn extract_imfile_xmod(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("XMODIFIERS=") {
            let cleaned: String = rest.chars().filter(|&c| c != '"' && c != '\'').collect();
            if let Some(first) = cleaned.split_whitespace().next() {
                if !first.is_empty() {
                    return Some(first.to_string());
                }
            }
        }
    }
    None
}

// --- WeChat .desktop Exec= tokenizer & rewriter ---

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn tokenize_exec(s: &str) -> Vec<(usize, usize, &str)> {
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    let mut tokens = Vec::new();
    while i < n {
        while i < n && (bytes[i] == b' ' || bytes[i] == b'\t') {
            i += 1;
        }
        if i >= n {
            break;
        }
        let start = i;
        let mut quote: Option<u8> = None;
        while i < n {
            let c = bytes[i];
            match quote {
                None => {
                    if c == b' ' || c == b'\t' {
                        break;
                    }
                    if c == b'"' || c == b'\'' {
                        quote = Some(c);
                        i += 1;
                    } else if c == b'\\' && i + 1 < n {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                Some(b'"') => {
                    if c == b'\\' && i + 1 < n {
                        i += 2;
                    } else if c == b'"' {
                        quote = None;
                        i += 1;
                    } else {
                        i += 1;
                    }
                }
                Some(_) => {
                    if c == b'\'' {
                        quote = None;
                    }
                    i += 1;
                }
            }
        }
        tokens.push((start, i, &s[start..i]));
    }
    tokens
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn unquote_simple(tok: &str) -> &str {
    let b = tok.as_bytes();
    if b.len() >= 2 && b[0] == b[b.len() - 1] && (b[0] == b'"' || b[0] == b'\'') {
        &tok[1..tok.len() - 1]
    } else {
        tok
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_assignment(tok: &str) -> Option<&str> {
    if let Some(inner) = tok.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        let (key, val) = inner.split_once('=')?;
        if !valid_env_name(key) {
            return None;
        }
        let bytes = val.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
            } else if bytes[i] == b'"' || bytes[i].is_ascii_whitespace() {
                return None;
            } else {
                i += 1;
            }
        }
        return Some(key);
    }
    if let Some(inner) = tok.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
        let (key, val) = inner.split_once('=')?;
        if !valid_env_name(key) {
            return None;
        }
        if val.bytes().any(|b| b == b'\'' || b.is_ascii_whitespace()) {
            return None;
        }
        return Some(key);
    }
    let (key, _) = tok.split_once('=')?;
    valid_env_name(key).then_some(key)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_env_prefix(tokens: &[(usize, usize, &str)]) -> (bool, usize) {
    if tokens.is_empty() {
        return (false, 0);
    }
    let cmd = unquote_simple(tokens[0].2);
    if !matches!(cmd, "env" | "/usr/bin/env" | "/bin/env") {
        return (false, 0);
    }
    let mut i = 1;
    while i < tokens.len() {
        let t = tokens[i].2;
        if t == "--" {
            i += 1;
            break;
        }
        if t == "-S"
            || t == "--split-string"
            || t.starts_with("-S")
            || t.starts_with("--split-string=")
        {
            return (false, 0);
        }
        if !t.starts_with('-') {
            break;
        }
        if matches!(t, "--unset" | "--chdir" | "--argv0") {
            i = (i + 2).min(tokens.len());
        } else if t.starts_with("--") || t == "-" {
            i += 1;
        } else {
            let opts = &t[1..];
            let mut needs_arg = false;
            let len = opts.len();
            for (idx_c, ch) in opts.char_indices() {
                if ch == 'S' {
                    return (false, 0);
                }
                if matches!(ch, 'u' | 'C' | 'a') {
                    needs_arg = idx_c + ch.len_utf8() == len;
                    break;
                }
            }
            i = (i + if needs_arg { 2 } else { 1 }).min(tokens.len());
        }
    }
    (true, i)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn is_shell_delim(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t' | b';' | b'&' | b'|' | b'(' | b')' | b'\'' | b'"'
    )
}

/// Replaces inline `QT_IM_MODULE=fcitx[5]` and `IBUS_USE_PORTAL=0` inside a `sh -c "..."`
/// command string (matching `SHELL_QT_RE` and `SHELL_PORTAL_RE` in the original Python helper).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn replace_shell_assign(raw: &str, key: &str, values: &[&str], replacement: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut pos = 0;
    let needle = format!("{key}=");
    while pos < raw.len() {
        let Some(rel) = raw[pos..].find(&needle) else {
            out.push_str(&raw[pos..]);
            break;
        };
        let start = pos + rel;
        let pre_ok = start == 0
            || matches!(
                bytes[start - 1],
                b' ' | b'\t' | b';' | b'&' | b'|' | b'(' | b'\'' | b'"'
            );
        let after_eq = start + needle.len();
        let matched_len = if pre_ok {
            values.iter().find_map(|v| {
                let candidates = [
                    format!("\\\"{v}\\\""),
                    format!("\"{v}\""),
                    format!("'{v}'"),
                    (*v).to_string(),
                ];
                candidates.into_iter().find_map(|cand| {
                    if raw[after_eq..].starts_with(&cand) {
                        let end = after_eq + cand.len();
                        if end == raw.len() || is_shell_delim(bytes[end]) {
                            return Some(cand.len());
                        }
                    }
                    None
                })
            })
        } else {
            None
        };
        if let Some(vlen) = matched_len {
            out.push_str(&raw[pos..start]);
            out.push_str(replacement);
            pos = after_eq + vlen;
        } else {
            out.push_str(&raw[pos..after_eq]);
            pos = after_eq;
        }
    }
    out
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn rewrite_shell_cmd(cmd_str: &str, cmd_tokens: &[(usize, usize, &str)]) -> String {
    if cmd_tokens.is_empty() {
        return cmd_str.to_string();
    }
    let base = cmd_tokens[0].0;
    let prog = Path::new(unquote_simple(cmd_tokens[0].2))
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if !matches!(prog, "sh" | "bash" | "dash" | "zsh" | "ksh" | "ash") {
        return cmd_str.to_string();
    }
    let mut j = 1;
    while j < cmd_tokens.len() {
        let t = cmd_tokens[j].2;
        if t == "--" || !t.starts_with('-') {
            break;
        }
        if !t.starts_with("--") && t.ends_with('c') && j + 1 < cmd_tokens.len() {
            let (s0, s1, raw) = cmd_tokens[j + 1];
            let updated = replace_shell_assign(
                raw,
                "QT_IM_MODULE",
                &["fcitx5", "fcitx"],
                "QT_IM_MODULE=ibus",
            );
            let updated =
                replace_shell_assign(&updated, "IBUS_USE_PORTAL", &["0"], "IBUS_USE_PORTAL=1");
            if updated != raw {
                return format!(
                    "{}{}{}",
                    &cmd_str[..s0 - base],
                    updated,
                    &cmd_str[s1 - base..]
                );
            }
            break;
        }
        j += 1;
    }
    cmd_str.to_string()
}

/// Rewrites one `Exec=` value (without the `Exec=` prefix) so WeChat runs with
/// `QT_IM_MODULE=ibus IBUS_USE_PORTAL=1`, preserving other `env` flags and variables.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn rewrite_wechat_exec(body: &str) -> String {
    let tokens = tokenize_exec(body);
    if tokens.is_empty() {
        return body.to_string();
    }
    let (has_env, flag_end) = parse_env_prefix(&tokens);
    let mut i = flag_end;
    let mut orig_assigns: Vec<(&str, &str)> = Vec::new();
    while i < tokens.len() {
        let Some(key) = parse_assignment(tokens[i].2) else {
            break;
        };
        orig_assigns.push((key, tokens[i].2));
        i += 1;
    }
    let cmd_tokens = &tokens[i..];
    let cmd_orig = cmd_tokens.first().map_or("", |t| &body[t.0..]);
    let cmd_new = rewrite_shell_cmd(cmd_orig, cmd_tokens);

    let mut new_assigns: Vec<String> = Vec::new();
    let mut seen_qt = false;
    let mut seen_portal = false;
    for &(key, raw) in &orig_assigns {
        if key == "QT_IM_MODULE" {
            if !seen_qt {
                seen_qt = true;
                new_assigns.push("QT_IM_MODULE=ibus".into());
            }
        } else if key == "IBUS_USE_PORTAL" {
            if !seen_portal {
                seen_portal = true;
                new_assigns.push("IBUS_USE_PORTAL=1".into());
            }
        } else {
            new_assigns.push(raw.into());
        }
    }

    if seen_qt && !seen_portal {
        let pos = new_assigns
            .iter()
            .position(|a| a == "QT_IM_MODULE=ibus")
            .unwrap();
        new_assigns.insert(pos + 1, "IBUS_USE_PORTAL=1".into());
    } else if seen_portal && !seen_qt {
        let pos = new_assigns
            .iter()
            .position(|a| a == "IBUS_USE_PORTAL=1")
            .unwrap();
        new_assigns.insert(pos, "QT_IM_MODULE=ibus".into());
    } else if !seen_qt && !seen_portal {
        new_assigns.insert(0, "IBUS_USE_PORTAL=1".into());
        new_assigns.insert(0, "QT_IM_MODULE=ibus".into());
    }

    let orig_raws: Vec<&str> = orig_assigns.iter().map(|&(_, r)| r).collect();
    if has_env
        && new_assigns.len() == orig_raws.len()
        && new_assigns.iter().zip(&orig_raws).all(|(a, b)| a == b)
        && cmd_new == cmd_orig
    {
        return body.to_string();
    }

    let prefix = if has_env {
        &body[..tokens[flag_end - 1].1]
    } else {
        "env"
    };
    let mut parts = Vec::with_capacity(1 + new_assigns.len() + 1);
    parts.push(prefix.to_string());
    parts.extend(new_assigns);
    if !cmd_new.is_empty() {
        parts.push(cmd_new);
    }
    parts.join(" ")
}

/// Rewrites every `Exec=` line in a WeChat `.desktop` file; returns `Some(new_text)` only when the
/// content changed.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn rewrite_wechat_desktop_text(orig: &str) -> Option<String> {
    let mut out = String::with_capacity(orig.len() + 64);
    for chunk in orig.split_inclusive('\n') {
        if let Some(rest) = chunk.strip_prefix("Exec=") {
            let eol = if chunk.ends_with('\n') { "\n" } else { "" };
            let body = rest.trim_end_matches(['\r', '\n']);
            let rewritten = if body.trim().is_empty() {
                body.to_string()
            } else {
                rewrite_wechat_exec(body)
            };
            out.push_str("Exec=");
            out.push_str(&rewritten);
            out.push_str(eol);
        } else {
            out.push_str(chunk);
        }
    }
    (out != orig).then_some(out)
}

/// Inserts `X-SebType-Managed=true` right after the first `[Desktop Entry]` line.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn insert_desktop_managed_marker(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 24);
    let mut inserted = false;
    for chunk in text.split_inclusive('\n') {
        out.push_str(chunk);
        if !inserted && chunk.trim_end_matches(['\r', '\n']) == "[Desktop Entry]" {
            if !chunk.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("X-SebType-Managed=true\n");
            inserted = true;
        }
    }
    out
}

// --- Legacy Fcitx5 profile cleanup & 0.4.x undo restoration ---

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
type IniSections = Vec<(String, Vec<String>)>;

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_ini_sections(text: &str) -> IniSections {
    let mut secs: IniSections = Vec::new();
    for raw in text.lines() {
        let s = raw.trim();
        if let Some(name) = s.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
            secs.push((name.to_string(), Vec::new()));
        } else if !s.is_empty() {
            if let Some((_, lines)) = secs.last_mut() {
                lines.push(raw.to_string());
            }
        }
    }
    secs
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn ini_kv(lines: &[String]) -> BTreeMap<&str, &str> {
    let mut map = BTreeMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once('=') {
            map.insert(k, v);
        }
    }
    map
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_group_header(sec: &str) -> Option<usize> {
    sec.strip_prefix("Groups/")
        .filter(|rest| !rest.contains('/'))
        .and_then(|n| n.parse().ok())
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_group_item(sec: &str) -> Option<(usize, usize)> {
    let rest = sec.strip_prefix("Groups/")?;
    let (g, tail) = rest.split_once("/Items/")?;
    if tail.contains('/') {
        return None;
    }
    Some((g.parse().ok()?, tail.parse().ok()?))
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn extract_fcitx5_groups(secs: &IniSections) -> Vec<(Vec<String>, Vec<Vec<String>>)> {
    type GroupEntry = (Vec<String>, BTreeMap<usize, Vec<String>>);
    let mut groups: BTreeMap<usize, GroupEntry> = BTreeMap::new();
    for (name, lines) in secs {
        if let Some(g) = parse_group_header(name) {
            groups.entry(g).or_default().0 = lines.clone();
        } else if let Some((g, i)) = parse_group_item(name) {
            groups.entry(g).or_default().1.insert(i, lines.clone());
        }
    }
    groups
        .into_values()
        .map(|(lines, items)| (lines, items.into_values().collect()))
        .collect()
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn ini_unquote(v: Option<&str>) -> Option<String> {
    let v = v?;
    let bytes = v.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"' {
        let inner = &v[1..v.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        Some(out)
    } else {
        Some(v.to_string())
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn tsv_unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Removes any stale `Name=sebtype` entry from legacy `~/.config/fcitx5/profile`, falling back to
/// `keyboard-<Default Layout>` if a group becomes empty and repairing `DefaultIM`.
/// Returns `None` if `Name=sebtype` is not present.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn clean_fcitx5_profile_text(text: &str) -> Option<String> {
    if !text.lines().any(|l| l == "Name=sebtype") {
        return None;
    }
    let secs = parse_ini_sections(text);
    let groups = extract_fcitx5_groups(&secs);
    let mut out: Vec<String> = Vec::new();
    for (g_idx, (mut lines, raw_items)) in groups.into_iter().enumerate() {
        let mut items: Vec<Vec<String>> = raw_items
            .into_iter()
            .filter(|item| ini_kv(item).get("Name").copied() != Some("sebtype"))
            .collect();
        if items.is_empty() {
            let layout = ini_kv(&lines)
                .get("Default Layout")
                .copied()
                .filter(|s| !s.is_empty())
                .unwrap_or("us");
            items.push(vec![format!("Name=keyboard-{layout}"), "Layout=".into()]);
        }
        let names: Vec<String> = items
            .iter()
            .map(|i| ini_kv(i).get("Name").copied().unwrap_or("").to_string())
            .collect();
        let cur_default = ini_kv(&lines).get("DefaultIM").copied().unwrap_or("");
        if cur_default == "sebtype" || !names.iter().any(|n| n == cur_default) {
            let first_name = names[0].clone();
            lines = lines
                .into_iter()
                .map(|l| {
                    if l.starts_with("DefaultIM=") {
                        format!("DefaultIM={first_name}")
                    } else {
                        l
                    }
                })
                .collect();
        }
        out.push(format!("[Groups/{g_idx}]"));
        out.extend(lines);
        out.push(String::new());
        for (i_idx, item) in items.into_iter().enumerate() {
            out.push(format!("[Groups/{g_idx}/Items/{i_idx}]"));
            out.extend(item);
            out.push(String::new());
        }
    }
    for (name, lines) in secs {
        if parse_group_header(&name).is_some() || parse_group_item(&name).is_some() {
            continue;
        }
        out.push(format!("[{name}]"));
        out.extend(lines);
        out.push(String::new());
    }
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    Some(format!("{}\n", out.join("\n")))
}

#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub enum RestoreProfileOutcome {
    Unchanged,
    RemoveFile,
    Write(String),
}

/// Restores legacy 0.4.x Fcitx5 groups & items from `groups.tsv` and sorted backup `profile`
/// snapshots during `--undo-all`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn restore_fcitx5_profile_text(
    current_text: &str,
    backup_profiles: &[String],
    groups_tsv: Option<&str>,
) -> RestoreProfileOutcome {
    let secs = parse_ini_sections(current_text);
    let current = extract_fcitx5_groups(&secs);

    let mut taken: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut made: BTreeSet<String> = BTreeSet::new();
    let mut default_before: BTreeMap<String, String> = BTreeMap::new();
    let mut default_after: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    if let Some(record) = groups_tsv {
        for line in record.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let parts: Vec<String> = line.split('\t').map(tsv_unescape).collect();
            if parts.len() < 5 {
                continue;
            }
            let (group, created, before_im, after_im, ims) =
                (&parts[0], &parts[1], &parts[2], &parts[3], &parts[4]);
            let got = taken.entry(group.clone()).or_default();
            for tok in ims.split_whitespace() {
                let (im, layout) = tok.split_once(':').unwrap_or((tok, ""));
                if !im.is_empty() && !got.iter().any(|(x, _)| x == im) {
                    got.push((im.to_string(), layout.to_string()));
                }
            }
            if created == "1" {
                made.insert(group.clone());
            }
            if !before_im.is_empty() && before_im != "sebtype" {
                default_before
                    .entry(group.clone())
                    .or_insert_with(|| before_im.clone());
            }
            let after_set = default_after
                .entry(group.clone())
                .or_insert_with(|| BTreeSet::from(["sebtype".to_string()]));
            after_set.insert(after_im.clone());
        }
    }

    type BackupGroup = (Option<String>, Vec<(String, String)>);
    let mut before: BTreeMap<Option<String>, BackupGroup> = BTreeMap::new();
    for btext in backup_profiles {
        for (lines, items) in extract_fcitx5_groups(&parse_ini_sections(btext)) {
            if items
                .iter()
                .all(|i| ini_kv(i).get("Name").copied() != Some("sebtype"))
            {
                let kv = ini_kv(&lines);
                let gn = ini_unquote(kv.get("Name").copied());
                let def = kv.get("DefaultIM").map(|s| (*s).to_string());
                let old_items: Vec<(String, String)> = items
                    .iter()
                    .filter_map(|i| {
                        let ikv = ini_kv(i);
                        let name = *ikv.get("Name")?;
                        if matches!(name, "keyboard-us" | "rime" | "mozc") {
                            Some((
                                name.to_string(),
                                ikv.get("Layout").copied().unwrap_or("").to_string(),
                            ))
                        } else {
                            None
                        }
                    })
                    .collect();
                before.insert(gn, (def, old_items));
            }
        }
    }

    let mut changed = false;
    let mut kept: Vec<(Vec<String>, Vec<Vec<String>>)> = Vec::new();
    let mut dropped: BTreeSet<String> = BTreeSet::new();

    for (mut lines, mut items) in current {
        let group = ini_unquote(ini_kv(&lines).get("Name").copied());
        let group_str = group.as_deref().unwrap_or("");
        let names: Vec<Option<String>> = items
            .iter()
            .map(|i| ini_kv(i).get("Name").map(|s| (*s).to_string()))
            .collect();
        let has_sebtype = names.iter().any(|n| n.as_deref() == Some("sebtype"));
        let (old_default, old) = before
            .get(&group)
            .cloned()
            .unwrap_or_else(|| (None, Vec::new()));
        let mut back = taken.get(group_str).cloned().unwrap_or_default();
        for item in old {
            if !back.iter().any(|(im, _)| im == &item.0) {
                back.push(item);
            }
        }
        let is_made = group.as_deref().is_some_and(|g| made.contains(g));

        if has_sebtype || !back.is_empty() || is_made {
            let default = default_before.get(group_str).cloned().or(old_default);
            if has_sebtype {
                let at = names
                    .iter()
                    .position(|n| n.as_deref() == Some("sebtype"))
                    .unwrap();
                let mut filtered: Vec<Vec<String>> = items
                    .into_iter()
                    .zip(names.iter())
                    .filter(|(_, n)| n.as_deref() != Some("sebtype"))
                    .map(|(i, _)| i)
                    .collect();
                let insert_items: Vec<Vec<String>> = back
                    .iter()
                    .filter(|(im, _)| !names.iter().any(|n| n.as_deref() == Some(im.as_str())))
                    .map(|(im, layout)| vec![format!("Name={im}"), format!("Layout={layout}")])
                    .collect();
                let at = at.min(filtered.len());
                filtered.splice(at..at, insert_items);
                items = filtered;
                changed = true;
            } else {
                let missing_items: Vec<Vec<String>> = back
                    .iter()
                    .filter(|(im, _)| !names.iter().any(|n| n.as_deref() == Some(im.as_str())))
                    .map(|(im, layout)| vec![format!("Name={im}"), format!("Layout={layout}")])
                    .collect();
                if !missing_items.is_empty() {
                    items.extend(missing_items);
                    changed = true;
                }
            }
            if items.is_empty() && is_made {
                if let Some(g) = group {
                    dropped.insert(g);
                }
                changed = true;
                continue;
            }
            if items.is_empty() {
                let layout = ini_kv(&lines)
                    .get("Default Layout")
                    .copied()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("us");
                items.push(vec![format!("Name=keyboard-{layout}"), "Layout=".into()]);
                changed = true;
            }
            let new_names: Vec<String> = items
                .iter()
                .filter_map(|i| ini_kv(i).get("Name").map(|s| (*s).to_string()))
                .collect();
            let now = ini_kv(&lines).get("DefaultIM").map(|s| (*s).to_string());
            let fallback_kbd = format!(
                "keyboard-{}",
                ini_kv(&lines)
                    .get("Default Layout")
                    .copied()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("us")
            );
            let after_set = default_after
                .get(group_str)
                .cloned()
                .unwrap_or_else(|| BTreeSet::from(["sebtype".to_string()]));
            if let Some(def) = default {
                let should_restore = now.as_deref().is_none_or(|n| {
                    after_set.contains(n) || n == fallback_kbd || !new_names.iter().any(|x| x == n)
                });
                if new_names.iter().any(|x| x == &def)
                    && should_restore
                    && now.as_deref() != Some(def.as_str())
                {
                    lines = lines
                        .into_iter()
                        .map(|l| {
                            if l.split_once('=').is_some_and(|(k, _)| k == "DefaultIM") {
                                format!("DefaultIM={def}")
                            } else {
                                l
                            }
                        })
                        .collect();
                    changed = true;
                }
            }
        }
        kept.push((lines, items));
    }

    if !changed {
        return RestoreProfileOutcome::Unchanged;
    }
    if kept.is_empty() {
        return RestoreProfileOutcome::RemoveFile;
    }
    let mut out: Vec<String> = Vec::new();
    for (g, (lines, items)) in kept.into_iter().enumerate() {
        out.push(format!("[Groups/{g}]"));
        out.extend(lines);
        out.push(String::new());
        for (i, item) in items.into_iter().enumerate() {
            out.push(format!("[Groups/{g}/Items/{i}]"));
            out.extend(item);
            out.push(String::new());
        }
    }
    for (sec, mut lines) in secs {
        if sec == "GroupOrder" {
            let mut pairs: Vec<(usize, String)> = ini_kv(&lines)
                .into_iter()
                .filter_map(|(k, v)| Some((k.parse::<usize>().ok()?, v.to_string())))
                .collect();
            pairs.sort_by_key(|(k, _)| *k);
            let order: Vec<String> = pairs
                .into_iter()
                .map(|(_, v)| v)
                .filter(|v| ini_unquote(Some(v.as_str())).is_none_or(|u| !dropped.contains(&u)))
                .collect();
            lines = order
                .into_iter()
                .enumerate()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
        } else if parse_group_header(&sec).is_some() || parse_group_item(&sec).is_some() {
            continue;
        }
        out.push(format!("[{sec}]"));
        out.extend(lines);
        out.push(String::new());
    }
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    RestoreProfileOutcome::Write(format!("{}\n", out.join("\n")))
}

// --- Linux Configurator desktop & systemd update unit templates ---

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn configurator_desktop_entry(launch_bin: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=SebType Configurator\n\
         Name[zh_CN]=SebType 设置\n\
         Comment=SebType's settings: languages, candidate window, privacy and backup\n\
         Comment[zh_CN]=SebType 输入法设置：语言、候选窗、隐私和备份\n\
         Exec={}\n\
         Icon=sebtype-configurator\n\
         Categories=Settings;\n\
         Keywords=SebType;IME;input method;Pinyin;Wubi;Japanese;输入法;\n\
         StartupWMClass=sebtype-configurator\n",
        launch_bin.display()
    )
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn update_service_unit(launch_bin: &Path) -> String {
    format!(
        "[Unit]\n\
         Description=SebType's update check\n\n\
         [Service]\n\
         Type=oneshot\n\
         ExecStart=\"{}\" --check-updates\n\
         KillMode=process\n",
        launch_bin.display()
    )
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn update_timer_unit() -> &'static str {
    "[Unit]\n\
     Description=SebType's update check once a day\n\n\
     [Timer]\n\
     OnCalendar=daily\n\
     RandomizedDelaySec=1h\n\
     Persistent=true\n\n\
     [Install]\n\
     WantedBy=timers.target\n"
}

/// Inputs to the live-session self-check at the end of Linux setup.
#[derive(Clone, Debug, Default)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct LinuxSessionCheck {
    pub sebtype_under_kwin: bool,
    pub pre_sys_env_nonempty: bool,
    pub pre_portal: Option<String>,
    pub env_ibus_use_portal: Option<String>,
    pub has_plasma: bool,
    pub plasma_xmod: Option<String>,
    pub plasma_portal: Option<String>,
    pub fcitx_xmod: Option<String>,
    pub live_xmod: Option<String>,
    pub live_portal: Option<String>,
    pub stale_xmod_found: bool,
}

/// Returns the ordered live-session warning strings (without the `warning: ` prefix).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn linux_session_warnings(s: &LinuxSessionCheck) -> Vec<String> {
    let mut warnings = Vec::new();
    if !s.sebtype_under_kwin {
        warnings
            .push("SebType (sebtype-im) isn't running under KWin yet; log out and in again".into());
    }
    let missing_xmod = s.live_xmod.as_deref() != Some("@im=sebtype")
        || (s.has_plasma && s.plasma_xmod.as_deref() != Some("@im=sebtype"));
    let missing_portal = s.live_portal.as_deref() != Some("1")
        || (s.has_plasma && s.plasma_portal.as_deref() != Some("1"))
        || (s.pre_sys_env_nonempty && s.pre_portal.as_deref() != Some("1"))
        || s.env_ibus_use_portal.as_deref().is_some_and(|v| v != "1");
    let stale_prefix = if s.stale_xmod_found {
        "remove the stale line(s) above, then "
    } else {
        ""
    };
    if let Some(fcitx) = &s.fcitx_xmod {
        warnings.push(format!(
            "this session had XMODIFIERS={fcitx}; {stale_prefix}log out and in again \
             (or relaunch XWayland apps such as QQ and WeChat with the new environment) \
             so they pick up XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1"
        ));
    } else if missing_xmod && missing_portal {
        warnings.push(format!(
            "XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1 aren't in this session yet; \
             {stale_prefix}log out and in again (or relaunch XWayland apps such as QQ)"
        ));
    } else if missing_xmod {
        warnings.push(format!(
            "XMODIFIERS=@im=sebtype isn't in this session yet; {stale_prefix}log out and in again"
        ));
    } else if missing_portal {
        warnings.push(format!(
            "IBUS_USE_PORTAL=1 isn't in this session yet; {stale_prefix}log out and in again \
             (or relaunch XWayland apps such as QQ) so they pick up IBUS_USE_PORTAL=1 and XMODIFIERS=@im=sebtype"
        ));
    }
    warnings
}

// ============================================================================
// Windows setup state, language-list planning, unsynced words, and task XML
// ============================================================================

#[cfg_attr(not(windows), allow(dead_code))]
mod win_common {
    use super::*;

    pub const WIN_CLSID: &str = "{D4E5C593-4F73-475F-936C-0E29A6FE7A02}";
    pub const WIN_EN_CLSID: &str = "{5F3A9C1E-2B74-4D8A-9E61-7C4B8A1D3E05}";
    pub const WIN_EN_PROFILE: &str = "{9C6E4D12-7A3B-4E8F-B251-3D8C6F9E1A42}";
    pub const WIN_ZH_PROFILE: &str = "{8AA7DDAC-A4B8-4437-9C0B-8698879EC987}";
    pub const WIN_WB_PROFILE: &str = "{3E7F2C91-8A4B-4D16-9E5A-2C8F1B6D4A73}";
    pub const WIN_JA_PROFILE: &str = "{B148FB02-C235-45D6-996C-672C783ECD48}";
    pub const WIN_EN_TIP: &str =
        "0409:{5F3A9C1E-2B74-4D8A-9E61-7C4B8A1D3E05}{9C6E4D12-7A3B-4E8F-B251-3D8C6F9E1A42}";
    pub const WIN_ZH_TIP: &str =
        "0804:{D4E5C593-4F73-475F-936C-0E29A6FE7A02}{8AA7DDAC-A4B8-4437-9C0B-8698879EC987}";
    pub const WIN_WB_TIP: &str =
        "0804:{D4E5C593-4F73-475F-936C-0E29A6FE7A02}{3E7F2C91-8A4B-4D16-9E5A-2C8F1B6D4A73}";
    pub const WIN_JA_TIP: &str =
        "0411:{D4E5C593-4F73-475F-936C-0E29A6FE7A02}{B148FB02-C235-45D6-996C-672C783ECD48}";
    pub const WIN_WEASEL_CLSID: &str = "{A3F4CDED-B1E9-41EE-9CA6-7B4D0DE6CB0A}";
    pub const WIN_WEASEL_TIP: &str =
        "0804:{A3F4CDED-B1E9-41EE-9CA6-7B4D0DE6CB0A}{3D02CAB6-2B8E-4781-BA20-1C9267529467}";
    pub const WIN_MOZC_CLSID: &str = "{10A67BC8-22FA-4A59-90DC-2546652C56BF}";
    pub const WIN_MOZC_TIP: &str =
        "0411:{10A67BC8-22FA-4A59-90DC-2546652C56BF}{186F700C-71CF-43FE-A00E-AACB1D9E6D3D}";
    pub const WIN_US_TIP: &str = "0409:00000409";
    pub const WIN_TOGGLE_NAMES: [&str; 3] = ["Hotkey", "Language Hotkey", "Layout Hotkey"];

    /// Maps SebType language id (`en`, `zh`, `wb`, `ja`) to Windows BCP-47 tag.
    pub fn win_lang_tag(id: &str) -> Option<&'static str> {
        match id {
            "en" => Some("en-US"),
            "zh" | "wb" => Some("zh-Hans-CN"),
            "ja" => Some("ja"),
            _ => None,
        }
    }

    /// Parses a comma- or whitespace-separated `-Languages` string, rejecting unknown codes.
    pub fn parse_win_languages(raw: &str) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        for tok in raw.split(|c: char| c == ',' || c.is_whitespace()) {
            if tok.is_empty() {
                continue;
            }
            if !matches!(tok, "en" | "zh" | "wb" | "ja") {
                return Err(format!("-Languages takes en, zh, wb and ja, not '{raw}'"));
            }
            if !out.iter().any(|existing| existing == tok) {
                out.push(tok.to_string());
            }
        }
        Ok(out)
    }

    /// Deserializes `null`, a single `T`, or a JSON array of `T` (PowerShell 5.1 `ConvertTo-Json`
    /// collapses 1-element arrays to scalars/objects).
    fn de_one_or_many<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum OneOrMany<T> {
            Many(Vec<T>),
            One(T),
        }
        let opt = Option::<OneOrMany<T>>::deserialize(deserializer)?;
        Ok(match opt {
            None => Vec::new(),
            Some(OneOrMany::Many(v)) => v,
            Some(OneOrMany::One(x)) => vec![x],
        })
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    pub struct WinLangEntry {
        pub tag: String,
        #[serde(default, deserialize_with = "de_one_or_many")]
        pub tips: Vec<String>,
    }

    /// Snapshot of Windows' International cmdlets passed from `setup.ps1` to `sebtype-configurator`.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    pub struct WinSnapshot {
        #[serde(default, deserialize_with = "de_one_or_many")]
        pub languages: Vec<WinLangEntry>,
        #[serde(default)]
        pub default_input_method: Option<String>,
        #[serde(default)]
        pub legacy_switching_mode: bool,
    }

    /// Persisted `%LOCALAPPDATA%\SebType\setup.json` schema (wire-compatible with legacy `setup.ps1`).
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    pub struct WinSetupState {
        #[serde(default)]
        pub backup: String,
        #[serde(default, deserialize_with = "de_one_or_many")]
        pub chosen: Vec<String>,
        #[serde(default, deserialize_with = "de_one_or_many")]
        pub languages: Vec<WinLangEntry>,
        #[serde(default)]
        pub default_input_method: Option<String>,
        #[serde(default)]
        pub legacy_switching_mode: bool,
        #[serde(default)]
        pub toggle: BTreeMap<String, Option<String>>,
        #[serde(default, deserialize_with = "de_one_or_many")]
        pub reg_backups: Vec<String>,
        #[serde(default, deserialize_with = "de_one_or_many")]
        pub tip_keys: Vec<String>,
        /// Preserves legacy pre-#564/#565 fields (`RimeBackup`, `RimeSettingsExisted`, `MozcBackup`).
        #[serde(flatten)]
        pub extra: BTreeMap<String, serde_json::Value>,
    }

    impl WinSetupState {
        pub fn parse_json(text: &str) -> serde_json::Result<Self> {
            serde_json::from_str(text.trim_start_matches('\u{feff}'))
        }

        pub fn rime_backup(&self) -> Option<&str> {
            self.extra
                .get("RimeBackup")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        }

        pub fn rime_settings_existed(&self) -> Option<bool> {
            self.extra
                .get("RimeSettingsExisted")
                .and_then(|v| v.as_bool())
        }

        pub fn has_mozc_backup_prop(&self) -> bool {
            self.extra.contains_key("MozcBackup")
        }

        pub fn mozc_backup(&self) -> Option<&str> {
            self.extra
                .get("MozcBackup")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        }
    }

    /// Parses `WinSnapshot` JSON, tolerating a UTF-8 BOM from PowerShell 5.1.
    pub fn parse_win_snapshot(text: &str) -> serde_json::Result<WinSnapshot> {
        serde_json::from_str(text.trim_start_matches('\u{feff}'))
    }

    /// Strips SebType, Weasel, and Mozc TIPs from a language list snapshot and drops empty entries.
    pub fn filter_sebtype_tips(languages: &[WinLangEntry]) -> Vec<WinLangEntry> {
        let strip = [
            WIN_EN_TIP,
            WIN_ZH_TIP,
            WIN_WB_TIP,
            WIN_JA_TIP,
            WIN_WEASEL_TIP,
            WIN_MOZC_TIP,
        ];
        languages
            .iter()
            .filter_map(|entry| {
                let tips: Vec<String> = entry
                    .tips
                    .iter()
                    .filter(|t| !strip.iter().any(|s| t.eq_ignore_ascii_case(s)))
                    .cloned()
                    .collect();
                (!tips.is_empty()).then(|| WinLangEntry {
                    tag: entry.tag.clone(),
                    tips,
                })
            })
            .collect()
    }

    /// Formats a Windows language list identically to `setup.ps1`'s `Format-Languages`.
    pub fn format_win_languages(languages: &[WinLangEntry]) -> String {
        languages
            .iter()
            .map(|l| format!("{}[{}]", l.tag, l.tips.join(",")))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Computes the target Windows language list from the current list (`now`), the pre-SebType
    /// snapshot (`saved`), and the chosen SebType languages (`want`; empty on `-Undo`).
    /// Both `zh` (Pinyin) and `wb` (Wubi 86) share LANGID `0x0804`, so Windows requires them in
    /// one `zh-Hans-CN` entry in their relative order from `want`.
    pub fn compute_win_target_languages(
        now: &[WinLangEntry],
        saved: &[WinLangEntry],
        want: &[String],
    ) -> Vec<WinLangEntry> {
        let mut sebtype_tags: Vec<&str> = Vec::new();
        for w in want {
            if let Some(tag) = win_lang_tag(w) {
                if !sebtype_tags.contains(&tag) {
                    sebtype_tags.push(tag);
                }
            }
        }
        let en_now = now.iter().find(|l| l.tag.eq_ignore_ascii_case("en-US"));

        let mut zh_tips: Vec<String> = Vec::new();
        for id in want {
            match id.as_str() {
                "zh" if !zh_tips.iter().any(|t| t.eq_ignore_ascii_case(WIN_ZH_TIP)) => {
                    zh_tips.push(WIN_ZH_TIP.into());
                }
                "wb" if !zh_tips.iter().any(|t| t.eq_ignore_ascii_case(WIN_WB_TIP)) => {
                    zh_tips.push(WIN_WB_TIP.into());
                }
                _ => {}
            }
        }

        let mut out = Vec::new();
        if want.iter().any(|w| w == "en") {
            let mut tips = vec![WIN_EN_TIP.to_string()];
            if let Some(en) = en_now {
                for t in &en.tips {
                    if !t.eq_ignore_ascii_case(WIN_EN_TIP) && !t.eq_ignore_ascii_case(WIN_US_TIP) {
                        tips.push(t.clone());
                    }
                }
            }
            out.push(WinLangEntry {
                tag: "en-US".into(),
                tips,
            });
        }
        if !zh_tips.is_empty() {
            out.push(WinLangEntry {
                tag: "zh-Hans-CN".into(),
                tips: zh_tips,
            });
        }
        if want.iter().any(|w| w == "ja") {
            out.push(WinLangEntry {
                tag: "ja".into(),
                tips: vec![WIN_JA_TIP.into()],
            });
        }

        for l in saved {
            if !sebtype_tags.iter().any(|t| l.tag.eq_ignore_ascii_case(t)) {
                out.push(l.clone());
            }
        }

        let all_sebtype_tags = ["en-US", "zh-Hans-CN", "ja"];
        for l in now {
            let in_sebtype = sebtype_tags.iter().any(|t| l.tag.eq_ignore_ascii_case(t));
            let in_saved = saved.iter().any(|s| s.tag.eq_ignore_ascii_case(&l.tag));
            let in_all = all_sebtype_tags
                .iter()
                .any(|t| l.tag.eq_ignore_ascii_case(t));
            if !in_sebtype && !in_saved && !in_all {
                out.push(l.clone());
            }
        }
        out
    }

    /// What to delete when removing Chinese Pinyin (`"zh"`) and/or Wubi (`"wb"`) on Windows.
    /// `%APPDATA%\SebType\chinese` (`zh_user`) is shared by both profiles and must ONLY be
    /// removed when neither `"zh"` nor `"wb"` remains in `want`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ChineseRemovalPlan {
        pub remove_zh_profile: bool,
        pub remove_wb_profile: bool,
        pub remove_chinese_dir: bool,
    }

    pub fn plan_chinese_removal(removed: &[String], want: &[String]) -> ChineseRemovalPlan {
        let remove_zh_profile = removed.iter().any(|r| r == "zh");
        let remove_wb_profile = removed.iter().any(|r| r == "wb");
        let any_removed = remove_zh_profile || remove_wb_profile;
        let any_remaining = want.iter().any(|w| w == "zh" || w == "wb");
        ChineseRemovalPlan {
            remove_zh_profile,
            remove_wb_profile,
            remove_chinese_dir: any_removed && !any_remaining,
        }
    }

    /// Extracts valid SebType language IDs (`en`, `zh`, `wb`, `ja`) from Inno Setup's
    /// `Inno Setup: Selected Tasks` registry value, ignoring non-language tasks like `desktopicon`.
    pub fn parse_inno_selected_tasks(raw: &str) -> Vec<String> {
        let mut out = Vec::new();
        for tok in raw.split(|c: char| c == ',' || c.is_whitespace()) {
            if matches!(tok, "en" | "zh" | "wb" | "ja") && !out.iter().any(|e| e == tok) {
                out.push(tok.to_string());
            }
        }
        out
    }

    /// Extracts enabled SebType language IDs (`en`, `zh`, `wb`, `ja`) from Configurator's
    /// language list in order for persisting into `%LOCALAPPDATA%\SebType\setup.json`'s `Chosen`.
    pub fn win_chosen_from_langs(langs: &[(String, bool)]) -> Vec<String> {
        let mut out = Vec::new();
        for (id, on) in langs {
            if *on
                && matches!(id.as_str(), "en" | "zh" | "wb" | "ja")
                && !out.iter().any(|existing| existing == id)
            {
                out.push(id.clone());
            }
        }
        out
    }

    /// Transient handoff written by `user-prepare` and consumed by `user-apply` so both steps
    /// always act on the exact same resolved/migrated language list.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub struct PendingWinWant {
        pub raw: Vec<String>,
        pub effective: Vec<String>,
    }

    /// True when `languages` lists `WIN_ZH_TIP` under `zh-Hans-CN`.
    pub fn has_win_zh_tip(languages: &[WinLangEntry]) -> bool {
        languages.iter().any(|l| {
            l.tag.eq_ignore_ascii_case("zh-Hans-CN")
                && l.tips.iter().any(|t| t.eq_ignore_ascii_case(WIN_ZH_TIP))
        })
    }

    /// True when `languages` already lists `WIN_WB_TIP` under `zh-Hans-CN`.
    pub fn has_win_wb_tip(languages: &[WinLangEntry]) -> bool {
        languages.iter().any(|l| {
            l.tag.eq_ignore_ascii_case("zh-Hans-CN")
                && l.tips.iter().any(|t| t.eq_ignore_ascii_case(WIN_WB_TIP))
        })
    }

    /// Migrates requested Windows languages when upgrading a pre-#918 `Scheme=wubi86` user:
    /// if `conf_text` has `[Chinese] Scheme=wubi86` and `want` contains `"zh"` without `"wb"`:
    /// - if both `WIN_ZH_TIP` and `WIN_WB_TIP` are already present, keeps both (`zh` + `wb`);
    /// - otherwise (pre-migration `WIN_ZH_TIP`, or rerun after partial failure where `WIN_WB_TIP`
    ///   is already present without `WIN_ZH_TIP`), replaces `"zh"` with `"wb"`.
    pub fn migrate_win_legacy_wubi_want(
        want: &[String],
        conf_text: &str,
        current_languages: &[WinLangEntry],
    ) -> (Vec<String>, bool) {
        if !crate::conf::is_legacy_wubi(conf_text)
            || !want.iter().any(|w| w == "zh")
            || want.iter().any(|w| w == "wb")
        {
            return (want.to_vec(), false);
        }
        if has_win_wb_tip(current_languages) && has_win_zh_tip(current_languages) {
            let mut merged = Vec::with_capacity(want.len() + 1);
            for w in want {
                merged.push(w.clone());
                if w == "zh" {
                    merged.push("wb".to_string());
                }
            }
            return (merged, true);
        }
        let migrated = want
            .iter()
            .map(|w| {
                if w == "zh" {
                    "wb".to_string()
                } else {
                    w.clone()
                }
            })
            .collect();
        (migrated, true)
    }

    /// Resolves the effective language list for Windows Setup (`user-prepare` / `user-apply`):
    /// - When explicit `--languages` (`explicit_want`) is non-empty, starts from `explicit_want`.
    /// - Otherwise (standalone upgrade without `/TASKS`), carries forward `saved_chosen` from
    ///   `setup.json`, falling back to `inno_tasks` (and finally `["en", "zh", "ja"]`).
    /// - Then applies legacy `[Chinese] Scheme=wubi86` migration against `current_languages`.
    pub fn resolve_win_user_want(
        explicit_want: &[String],
        saved_chosen: &[String],
        inno_tasks: &[String],
        conf_text: &str,
        current_languages: &[WinLangEntry],
    ) -> Vec<String> {
        let base: Vec<String> = if !explicit_want.is_empty() {
            explicit_want.to_vec()
        } else if !saved_chosen.is_empty() {
            saved_chosen.to_vec()
        } else if !inno_tasks.is_empty() {
            inno_tasks.to_vec()
        } else {
            vec!["en".into(), "zh".into(), "ja".into()]
        };
        migrate_win_legacy_wubi_want(&base, conf_text, current_languages).0
    }

    /// Reads SebType's four languages (`en`, `zh`, `wb`, `ja`) from Windows' `WinUserLanguageList`
    /// (`(tag, comma_separated_tips)`), enabled ones first in Win+Space order, then disabled ones.
    pub fn win_langs_from_list(list: &[(String, String)]) -> Vec<(String, bool)> {
        let mut out: Vec<(String, bool)> = Vec::new();
        let mut push_on = |id: &str| {
            if !out.iter().any(|(i, _)| i == id) {
                out.push((id.to_string(), true));
            }
        };
        for (tag, tips) in list {
            if tag.eq_ignore_ascii_case("en-US") {
                push_on("en");
            } else if tag.eq_ignore_ascii_case("zh-Hans-CN") {
                for tip in tips.split(',').map(str::trim) {
                    if tip.eq_ignore_ascii_case(WIN_ZH_TIP) {
                        push_on("zh");
                    } else if tip.eq_ignore_ascii_case(WIN_WB_TIP) {
                        push_on("wb");
                    }
                }
            } else if tag.eq_ignore_ascii_case("ja") {
                push_on("ja");
            }
        }
        for id in ["en", "zh", "wb", "ja"] {
            if !out.iter().any(|(i, _)| i == id) {
                out.push((id.to_string(), false));
            }
        }
        out
    }

    /// Computes the updated Windows `WinUserLanguageList` for Configurator's Languages page:
    /// groups enabled `"zh"` and `"wb"` inside ONE `zh-Hans-CN` entry in their relative order
    /// from `langs`, preserving any non-SebType Chinese TIPs and any other Windows languages.
    pub fn win_apply_langs(
        list: &[(String, String)],
        langs: &[(String, bool)],
    ) -> Vec<(String, String)> {
        let other_zh_tips: Vec<String> = list
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case("zh-Hans-CN"))
            .map(|(_, tips)| {
                tips.split(',')
                    .map(str::trim)
                    .filter(|t| {
                        !t.is_empty()
                            && !t.eq_ignore_ascii_case(WIN_ZH_TIP)
                            && !t.eq_ignore_ascii_case(WIN_WB_TIP)
                    })
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let mut sebtype_zh_tips: Vec<&str> = Vec::new();
        for (id, on) in langs {
            if !*on {
                continue;
            }
            match id.as_str() {
                "zh" if !sebtype_zh_tips.contains(&WIN_ZH_TIP) => sebtype_zh_tips.push(WIN_ZH_TIP),
                "wb" if !sebtype_zh_tips.contains(&WIN_WB_TIP) => sebtype_zh_tips.push(WIN_WB_TIP),
                _ => {}
            }
        }

        let mut out: Vec<(String, String)> = Vec::new();
        let mut zh_emitted = false;
        for (id, _) in langs.iter().filter(|(_, on)| *on) {
            match id.as_str() {
                "en" => {
                    let tips = list
                        .iter()
                        .find(|(t, _)| t.eq_ignore_ascii_case("en-US"))
                        .map(|(_, tips)| tips.clone())
                        .unwrap_or_else(|| WIN_EN_TIP.into());
                    out.push(("en-US".into(), tips));
                }
                "zh" | "wb" => {
                    if !zh_emitted {
                        zh_emitted = true;
                        let mut all_tips: Vec<String> =
                            sebtype_zh_tips.iter().map(|&s| s.to_owned()).collect();
                        all_tips.extend(other_zh_tips.iter().cloned());
                        out.push(("zh-Hans-CN".into(), all_tips.join(",")));
                    }
                }
                "ja" => {
                    let tips = list
                        .iter()
                        .find(|(t, _)| t.eq_ignore_ascii_case("ja"))
                        .map(|(_, tips)| tips.clone())
                        .unwrap_or_else(|| WIN_JA_TIP.into());
                    out.push(("ja".into(), tips));
                }
                _ => {}
            }
        }
        if !zh_emitted && !other_zh_tips.is_empty() {
            out.push(("zh-Hans-CN".into(), other_zh_tips.join(",")));
        }
        for (tag, tips) in list {
            if !tag.eq_ignore_ascii_case("en-US")
                && !tag.eq_ignore_ascii_case("zh-Hans-CN")
                && !tag.eq_ignore_ascii_case("ja")
            {
                out.push((tag.clone(), tips.clone()));
            }
        }
        out
    }

    /// Ensures every chosen SebType language (`en`, `zh`, `wb`, `ja`) has its SebType TIP in
    /// Windows' language list (grouping `zh` and `wb` in one `zh-Hans-CN` entry while preserving
    /// non-SebType Chinese TIPs); returns `None` when nothing is missing.
    pub fn win_with_text_service(
        list: &[(String, String)],
        chosen: &[String],
    ) -> Option<Vec<(String, String)>> {
        let mut out = list.to_vec();
        if chosen.iter().any(|c| c == "en") {
            match out
                .iter_mut()
                .find(|(t, _)| t.eq_ignore_ascii_case("en-US"))
            {
                Some((_, tips)) => {
                    let has_tip = tips.split(',').any(|t| t.eq_ignore_ascii_case(WIN_EN_TIP));
                    let has_us = tips.split(',').any(|t| t.eq_ignore_ascii_case(WIN_US_TIP));
                    if !has_tip || has_us {
                        let mut kept: Vec<&str> = tips
                            .split(',')
                            .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case(WIN_US_TIP))
                            .collect();
                        if !has_tip {
                            kept.insert(0, WIN_EN_TIP);
                        }
                        *tips = kept.join(",");
                    }
                }
                None => out.push(("en-US".into(), WIN_EN_TIP.into())),
            }
        }

        let mut want_zh_tips: Vec<&str> = Vec::new();
        for c in chosen {
            match c.as_str() {
                "zh" if !want_zh_tips.contains(&WIN_ZH_TIP) => want_zh_tips.push(WIN_ZH_TIP),
                "wb" if !want_zh_tips.contains(&WIN_WB_TIP) => want_zh_tips.push(WIN_WB_TIP),
                _ => {}
            }
        }
        if !want_zh_tips.is_empty() {
            match out
                .iter_mut()
                .find(|(t, _)| t.eq_ignore_ascii_case("zh-Hans-CN"))
            {
                Some((_, tips)) => {
                    let existing: Vec<&str> = tips
                        .split(',')
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .collect();
                    let any_missing = want_zh_tips
                        .iter()
                        .any(|tip| !existing.iter().any(|t| t.eq_ignore_ascii_case(tip)));
                    if any_missing {
                        let mut rebuilt: Vec<&str> = want_zh_tips;
                        for t in &existing {
                            if !rebuilt.iter().any(|r| r.eq_ignore_ascii_case(t)) {
                                rebuilt.push(t);
                            }
                        }
                        *tips = rebuilt.join(",");
                    }
                }
                None => out.push(("zh-Hans-CN".into(), want_zh_tips.join(","))),
            }
        }

        if chosen.iter().any(|c| c == "ja") {
            match out.iter_mut().find(|(t, _)| t.eq_ignore_ascii_case("ja")) {
                Some((_, tips)) => {
                    let has_tip = tips.split(',').any(|t| t.eq_ignore_ascii_case(WIN_JA_TIP));
                    if !has_tip {
                        let mut kept: Vec<&str> = tips
                            .split(',')
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                            .collect();
                        kept.insert(0, WIN_JA_TIP);
                        *tips = kept.join(",");
                    }
                }
                None => out.push(("ja".into(), WIN_JA_TIP.into())),
            }
        }
        (out != list).then_some(out)
    }

    /// Migrates a Windows `WinUserLanguageList` for a legacy `[Chinese] Scheme=wubi86` user:
    /// if `zh-Hans-CN` has `WIN_ZH_TIP` and does not already have `WIN_WB_TIP`, replaces
    /// `WIN_ZH_TIP` with `WIN_WB_TIP` in place while preserving all other TIPs and languages.
    pub fn win_migrate_legacy_wubi_list(
        list: &[(String, String)],
    ) -> Option<Vec<(String, String)>> {
        let mut out = list.to_vec();
        let (_, tips) = out
            .iter_mut()
            .find(|(t, _)| t.eq_ignore_ascii_case("zh-Hans-CN"))?;
        let parts: Vec<&str> = tips
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect();
        let has_zh = parts.iter().any(|t| t.eq_ignore_ascii_case(WIN_ZH_TIP));
        let has_wb = parts.iter().any(|t| t.eq_ignore_ascii_case(WIN_WB_TIP));
        if !has_zh || has_wb {
            return None;
        }
        let replaced: Vec<&str> = parts
            .into_iter()
            .map(|t| {
                if t.eq_ignore_ascii_case(WIN_ZH_TIP) {
                    WIN_WB_TIP
                } else {
                    t
                }
            })
            .collect();
        *tips = replaced.join(",");
        Some(out)
    }

    /// Languages previously chosen that are now being removed.
    pub fn compute_removed_languages(chosen: &[String], want: &[String]) -> Vec<String> {
        chosen
            .iter()
            .filter(|c| !want.iter().any(|w| w == *c))
            .cloned()
            .collect()
    }

    /// Action PowerShell should take on `WinDefaultInputMethodOverride`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "Action", content = "Tip", rename_all = "PascalCase")]
    pub enum DefaultImAction {
        Keep,
        Set(String),
        Clear,
    }

    /// Computes the `WinDefaultInputMethodOverride` update for apply or undo.
    pub fn compute_default_im_action(
        undo: bool,
        want: &[String],
        removed: &[String],
        current_default: Option<&str>,
        saved_default: Option<&str>,
    ) -> (DefaultImAction, Option<String>) {
        if undo {
            if let Some(prev) = saved_default.filter(|s| !s.is_empty()) {
                return (DefaultImAction::Set(prev.to_string()), None);
            }
            if let Some(cur) = current_default {
                if [WIN_EN_TIP, WIN_ZH_TIP, WIN_WB_TIP, WIN_JA_TIP]
                    .iter()
                    .any(|t| cur.eq_ignore_ascii_case(t))
                {
                    return (DefaultImAction::Clear, None);
                }
            }
            return (DefaultImAction::Keep, None);
        }
        if removed.iter().any(|r| r == "en") {
            if current_default.is_some_and(|c| c.eq_ignore_ascii_case(WIN_EN_TIP)) {
                return match saved_default.filter(|s| !s.is_empty()) {
                    Some(prev) => (DefaultImAction::Set(prev.to_string()), None),
                    None => (DefaultImAction::Clear, None),
                };
            }
        } else if want.iter().any(|w| w == "en")
            && current_default.is_some_and(|c| c.eq_ignore_ascii_case(WIN_US_TIP))
        {
            return (
                DefaultImAction::Set(WIN_EN_TIP.to_string()),
                Some(format!(
                    "user: default input method override updated to {WIN_EN_TIP}"
                )),
            );
        }
        if removed.iter().any(|r| r == "zh")
            && current_default.is_some_and(|c| c.eq_ignore_ascii_case(WIN_ZH_TIP))
        {
            if want.iter().any(|w| w == "wb") {
                return (
                    DefaultImAction::Set(WIN_WB_TIP.to_string()),
                    Some(format!(
                        "user: default input method override updated to {WIN_WB_TIP}"
                    )),
                );
            }
            return match saved_default.filter(|s| !s.is_empty()) {
                Some(prev) => (DefaultImAction::Set(prev.to_string()), None),
                None => (DefaultImAction::Clear, None),
            };
        }
        if removed.iter().any(|r| r == "wb")
            && current_default.is_some_and(|c| c.eq_ignore_ascii_case(WIN_WB_TIP))
        {
            return match saved_default.filter(|s| !s.is_empty()) {
                Some(prev) => (DefaultImAction::Set(prev.to_string()), None),
                None => (DefaultImAction::Clear, None),
            };
        }
        (DefaultImAction::Keep, None)
    }

    /// Plan returned by `--setup-windows user-prepare` for the thin PowerShell wrapper to apply
    /// OS language-list cmdlets before calling `user-apply` / `user-undo`.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    pub struct WinUserPlan {
        pub nothing_to_undo: bool,
        pub target_languages: Vec<WinLangEntry>,
        pub target_languages_formatted: String,
        pub current_languages_formatted: String,
        pub languages_changed: bool,
        pub default_im_action: Option<DefaultImAction>,
        pub default_im_log: Option<String>,
        pub target_legacy_switching_mode: Option<bool>,
        pub unsent: bool,
        pub redeploy: bool,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum WordRemoval {
        Deleted,
        Kept(PathBuf),
    }

    impl WordRemoval {
        pub fn description(&self) -> String {
            match self {
                WordRemoval::Deleted => "deleted".into(),
                WordRemoval::Kept(target) => format!("kept in {}, not synced", target.display()),
            }
        }
        pub fn was_kept(&self) -> bool {
            matches!(self, WordRemoval::Kept(_))
        }
    }

    /// Removes a language's learned-words directory, or moves it into `<unsynced>/<name>` when
    /// sync failed (`keep == true`).
    pub fn remove_or_keep_words(
        dir: &Path,
        unsynced_dir: &Path,
        name: &str,
        keep: bool,
    ) -> io::Result<WordRemoval> {
        if !dir.exists() {
            return Ok(WordRemoval::Deleted);
        }
        if !keep {
            fs::remove_dir_all(dir)?;
            return Ok(WordRemoval::Deleted);
        }
        fs::create_dir_all(unsynced_dir)?;
        let target = unsynced_dir.join(name);
        if target.exists() {
            fs::remove_dir_all(&target)?;
        }
        move_path(dir, &target)?;
        Ok(WordRemoval::Kept(target))
    }

    /// Restores any previously kept unsynced learned-words folders for languages now in `want`,
    /// calling `before_restore(lang)` once before restoring each folder so servers can be stopped.
    pub fn restore_unsynced_words(
        unsynced_dir: &Path,
        want: &[String],
        zh_user: &Path,
        rime_user: &Path,
        ja_user: &Path,
        mozc_user: &Path,
        mut before_restore: impl FnMut(&str),
    ) -> io::Result<Vec<PathBuf>> {
        let want_zh_any = want.iter().any(|w| w == "zh" || w == "wb");
        let want_ja = want.iter().any(|w| w == "ja");
        let entries = [
            (want_zh_any, "zh", zh_user, "Chinese"),
            (want_zh_any, "zh", rime_user, "Rime"),
            (want_ja, "ja", ja_user, "Japanese"),
            (want_ja, "ja", mozc_user, "Mozc"),
        ];
        let mut restored = Vec::new();
        for (needed, lang, dest, name) in entries {
            let from = unsynced_dir.join(name);
            if needed && from.is_dir() {
                before_restore(lang);
                fs::create_dir_all(dest)?;
                for item in fs::read_dir(&from)? {
                    let item = item?;
                    let target = dest.join(item.file_name());
                    if target.is_dir() {
                        let _ = fs::remove_dir_all(&target);
                    } else if target.exists() {
                        let _ = fs::remove_file(&target);
                    }
                    move_path(&item.path(), &target)?;
                }
                fs::remove_dir(&from)?;
                restored.push(from);
            }
        }
        let _ = remove_dir_if_empty(unsynced_dir);
        Ok(restored)
    }

    /// Runs store/learning migration before removal sync so legacy Rime/Mozc learned words are migrated
    /// into SebType's stores before sync exports them. If either migration or sync fails, returns
    /// `(unsent = true, exit_code = 1)` so unmigrated or unsynced words are preserved rather than deleted.
    pub fn sync_before_removal_with(
        migrate: impl FnOnce() -> io::Result<()>,
        sync: impl FnOnce() -> Result<(), ()>,
    ) -> (bool, i32) {
        let migrate_ok = match migrate() {
            Ok(()) => true,
            Err(e) => {
                eprintln!("learning: {e}");
                false
            }
        };
        let sync_ok = sync().is_ok();
        let unsent = !migrate_ok || !sync_ok;
        (unsent, i32::from(unsent))
    }

    /// Cleans up Chinese learned words and optional legacy Rime folder/backup when `zh` is removed.
    /// Validates any referenced `RimeBackup` directory before modifying live user data.
    /// Returns `(description, kept_any)`.
    pub fn remove_zh_words(
        state: &WinSetupState,
        zh_user: &Path,
        rime_user: &Path,
        unsynced_dir: &Path,
        unsent: bool,
    ) -> io::Result<(String, bool)> {
        if let Some(rime_backup) = state.rime_backup() {
            let backup_path = Path::new(rime_backup);
            if !backup_path.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                    "legacy Rime backup folder is missing, refusing to delete live Rime data: {}",
                    backup_path.display()
                ),
                ));
            }
        }
        let zh_res = remove_or_keep_words(zh_user, unsynced_dir, "Chinese", unsent)?;
        let mut kept = zh_res.was_kept();
        let mut desc = zh_res.description();
        if let Some(rime_backup) = state.rime_backup() {
            let rime_res = remove_or_keep_words(rime_user, unsynced_dir, "Rime", unsent)?;
            if rime_res.was_kept() {
                kept = true;
                desc = format!("{desc}; legacy Rime {}", rime_res.description());
            }
            copy_dir_recursive(Path::new(rime_backup), rime_user)?;
        } else if rime_user.join("sebtype-data.txt").exists() {
            let rime_res = remove_or_keep_words(rime_user, unsynced_dir, "Rime", unsent)?;
            if rime_res.was_kept() {
                kept = true;
                desc = format!("{desc}; legacy Rime {}", rime_res.description());
            }
        }
        Ok((desc, kept))
    }

    /// Cleans up Japanese learned words and optional legacy Mozc folder/backup when `ja` is removed.
    /// Validates any referenced `MozcBackup` directory before modifying live user data.
    /// Returns `(description, kept_any)`.
    pub fn remove_ja_words(
        state: &WinSetupState,
        ja_user: &Path,
        mozc_user: &Path,
        unsynced_dir: &Path,
        unsent: bool,
    ) -> io::Result<(String, bool)> {
        if state.has_mozc_backup_prop() {
            if let Some(mozc_backup) = state.mozc_backup() {
                let backup_path = Path::new(mozc_backup);
                if !backup_path.is_dir() {
                    return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "legacy Mozc backup folder is missing, refusing to delete live Mozc data: {}",
                        backup_path.display()
                    ),
                ));
                }
            }
        }
        let ja_res = remove_or_keep_words(ja_user, unsynced_dir, "Japanese", unsent)?;
        let mut kept = ja_res.was_kept();
        let mut desc = ja_res.description();
        if state.has_mozc_backup_prop() {
            if let Some(mozc_backup) = state.mozc_backup() {
                let mozc_res = remove_or_keep_words(mozc_user, unsynced_dir, "Mozc", unsent)?;
                if mozc_res.was_kept() {
                    kept = true;
                    desc = format!("{desc}; legacy Mozc {}", mozc_res.description());
                }
                copy_dir_recursive(Path::new(mozc_backup), mozc_user)?;
            } else if mozc_user.exists() {
                let mozc_res = remove_or_keep_words(mozc_user, unsynced_dir, "Mozc", unsent)?;
                if mozc_res.was_kept() {
                    kept = true;
                    desc = format!("{desc}; legacy Mozc {}", mozc_res.description());
                }
            }
        }
        Ok((desc, kept))
    }

    fn xml_escape(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;")
    }

    /// Task Scheduler XML for Windows' daily `SebType update check` task (#422).
    pub fn update_check_task_xml(configurator_exe: &Path, user_id: &str) -> String {
        let exe = xml_escape(&configurator_exe.display().to_string());
        let who = xml_escape(user_id);
        format!(
            r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <CalendarTrigger>
      <StartBoundary>2026-01-01T12:00:00</StartBoundary>
      <RandomDelay>PT1H</RandomDelay>
      <ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay>
    </CalendarTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author"><UserId>{who}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal>
  </Principals>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT1H</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author">
    <Exec><Command>{exe}</Command><Arguments>--check-updates</Arguments></Exec>
  </Actions>
</Task>
"#
        )
    }
} // mod win_common

#[cfg_attr(not(windows), allow(unused_imports))]
pub use win_common::*;

#[cfg(test)]
mod tests {
    use super::*;

    fn test_tmp(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/test-tmp/setup-common-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn wechat_desktop_rewrites_all_forms_idempotently() {
        let cases = [
            (
                "[Desktop Entry]\nName=WeChat\nExec=/usr/bin/wechat %U\n",
                "[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /usr/bin/wechat %U\n",
            ),
            (
                "[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=fcitx QT_ACCESSIBILITY=1 /usr/bin/wechat %U\n",
                "[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 QT_ACCESSIBILITY=1 /usr/bin/wechat %U\n",
            ),
            (
                "[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=ibus /usr/bin/wechat %U\n",
                "[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /usr/bin/wechat %U\n",
            ),
            (
                "[Desktop Entry]\nName=WeChat\nExec=env IBUS_USE_PORTAL=1 /usr/bin/wechat %U\n",
                "[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /usr/bin/wechat %U\n",
            ),
            (
                "[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=\"wayland\" \"IBUS_USE_PORTAL=0\" QT_ACCESSIBILITY=1 /usr/bin/wechat %U\n",
                "[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 QT_ACCESSIBILITY=1 /usr/bin/wechat %U\n",
            ),
            (
                "[Desktop Entry]\nName=WeChat\nExec=env -u GTK_IM_MODULE /usr/bin/wechat %U\n",
                "[Desktop Entry]\nName=WeChat\nExec=env -u GTK_IM_MODULE QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /usr/bin/wechat %U\n",
            ),
            (
                "[Desktop Entry]\nName=WeChat\nExec=sh -c \"QT_IM_MODULE=fcitx IBUS_USE_PORTAL=0 /usr/bin/wechat %U\"\n",
                "[Desktop Entry]\nName=WeChat\nExec=env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 sh -c \"QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 /usr/bin/wechat %U\"\n",
            ),
        ];
        for (input, expected) in cases {
            let rewritten = rewrite_wechat_desktop_text(input).expect("should rewrite");
            assert_eq!(rewritten, expected, "input: {input}");
            assert_eq!(
                rewrite_wechat_desktop_text(&rewritten),
                None,
                "second pass must be idempotent for: {rewritten}"
            );
        }
        let marked = insert_desktop_managed_marker("[Desktop Entry]\nName=WeChat\n");
        assert_eq!(
            marked,
            "[Desktop Entry]\nX-SebType-Managed=true\nName=WeChat\n"
        );
    }

    #[test]
    fn clean_and_restore_fcitx5_profile() {
        let profile = "[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n\
                       [Groups/0/Items/0]\nName=sebtype\nLayout=\n\n\
                       [GroupOrder]\n0=Default\n";
        let cleaned = clean_fcitx5_profile_text(profile).expect("should clean sebtype");
        assert!(!cleaned.contains("Name=sebtype"));
        assert!(cleaned.contains("Name=keyboard-us"));
        assert!(cleaned.contains("DefaultIM=keyboard-us"));
        assert_eq!(clean_fcitx5_profile_text(&cleaned), None);

        // Undo from 0.4.x upgrade where 0.5 already cleaned Name=sebtype -> keyboard-us:
        let groups_tsv = "Default\t0\trime\tsebtype\tkeyboard-us: rime: mozc:\n";
        let restored = restore_fcitx5_profile_text(&cleaned, &[], Some(groups_tsv));
        let RestoreProfileOutcome::Write(out) = restored else {
            panic!("expected Write, got {restored:?}");
        };
        assert!(out.contains("DefaultIM=rime"), "{out}");
        assert!(out.contains("Name=rime"), "{out}");
        assert!(out.contains("Name=mozc"), "{out}");

        // Group created solely for SebType is removed cleanly when undone:
        let made_only = "[Groups/0]\nName=SebType\nDefault Layout=us\nDefaultIM=sebtype\n\n\
                         [Groups/0/Items/0]\nName=sebtype\nLayout=\n\n\
                         [GroupOrder]\n0=SebType\n";
        let made_tsv = "SebType\t1\t\tsebtype\t\n";
        assert_eq!(
            restore_fcitx5_profile_text(made_only, &[], Some(made_tsv)),
            RestoreProfileOutcome::RemoveFile
        );
    }

    #[test]
    fn env_file_scanner_and_imfile_checks() {
        assert!(is_sebtype_legacy_imfile_text(
            "# comment\n\nXMODIFIERS=@im=sebtype\n"
        ));
        assert!(!is_sebtype_legacy_imfile_text("XMODIFIERS=@im=fcitx\n"));
        assert!(is_sebtype_imfile_text("# Managed by SebType\nCUSTOM=1\n"));
        assert!(is_sebtype_imfile_text(
            "IBUS_USE_PORTAL=1\nXMODIFIERS=@im=sebtype\n"
        ));
        assert!(!is_sebtype_imfile_text(
            "CUSTOM=1\nXMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n"
        ));
        assert_eq!(
            extract_imfile_xmod("  XMODIFIERS=\"@im=fcitx\" # old\n").as_deref(),
            Some("@im=fcitx")
        );

        let text = "# XMODIFIERS=@im=fcitx\n\
                    export GTK_IM_MODULE=fcitx\n\
                    XMODIFIERS=@im=fcitx\n\
                    XMODIFIERS=\"@im=fcitx'\n\
                    XMODIFIERS=@im=fcitx some-app\n\
                    export XMODIFIERS=\"@im=fcitx5\"\n\
                    XMODIFIERS=@im=fcitx; export XMODIFIERS\n";
        let (im, xmod) = scan_env_text(Path::new("/etc/environment"), text, true);
        assert_eq!(im, vec!["/etc/environment:2:export GTK_IM_MODULE=fcitx"]);
        assert_eq!(
            xmod,
            vec![
                "/etc/environment:3:XMODIFIERS=@im=fcitx",
                "/etc/environment:6:export XMODIFIERS=\"@im=fcitx5\"",
                "/etc/environment:7:XMODIFIERS=@im=fcitx; export XMODIFIERS",
            ]
        );
    }

    #[test]
    fn linux_session_warnings_cover_clean_fcitx_and_portal_cases() {
        let clean = LinuxSessionCheck {
            sebtype_under_kwin: true,
            pre_sys_env_nonempty: true,
            pre_portal: Some("1".into()),
            env_ibus_use_portal: Some("1".into()),
            has_plasma: true,
            plasma_xmod: Some("@im=sebtype".into()),
            plasma_portal: Some("1".into()),
            fcitx_xmod: None,
            live_xmod: Some("@im=sebtype".into()),
            live_portal: Some("1".into()),
            stale_xmod_found: false,
        };
        assert!(linux_session_warnings(&clean).is_empty());

        let fcitx = LinuxSessionCheck {
            fcitx_xmod: Some("@im=fcitx".into()),
            stale_xmod_found: true,
            ..clean.clone()
        };
        let w = linux_session_warnings(&fcitx);
        assert_eq!(w.len(), 1);
        assert!(
            w[0].contains("this session had XMODIFIERS=@im=fcitx; remove the stale line(s) above")
        );

        let missing_portal = LinuxSessionCheck {
            plasma_portal: None,
            ..clean
        };
        let w = linux_session_warnings(&missing_portal);
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("IBUS_USE_PORTAL=1 isn't in this session yet"));
    }

    #[test]
    fn backup_helpers_find_oldest_and_dedupe_archive_names() {
        let dir = test_tmp("backups");
        let root = dir.join("backup");
        fs::create_dir_all(root.join("20260101-100000")).unwrap();
        fs::create_dir_all(root.join("20260201-100000")).unwrap();
        fs::write(root.join("20260101-100000/wechat.desktop"), "old").unwrap();
        fs::write(root.join("20260201-100000/wechat.desktop"), "new").unwrap();
        assert_eq!(
            oldest_backup_file(&root, "wechat.desktop"),
            Some(root.join("20260101-100000/wechat.desktop"))
        );
        let a1 = next_archive_path(&root, "20261222-120000");
        assert!(a1.ends_with("backup-until-20261222-120000"));
        fs::create_dir_all(&a1).unwrap();
        let a2 = next_archive_path(&root, "20261222-120000");
        assert!(a2.ends_with("backup-until-20261222-120000_2"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_state_parses_bom_and_ps51_collapsed_scalars_and_preserves_legacy_fields() {
        let ps51_json = "\u{feff}{\n\
            \"Backup\": \"C:\\\\Users\\\\t\\\\AppData\\\\Local\\\\SebType\\\\backup\\\\20260101-000000\",\n\
            \"Chosen\": \"zh\",\n\
            \"Languages\": { \"Tag\": \"en-US\", \"Tips\": \"0409:00000409\" },\n\
            \"DefaultInputMethod\": null,\n\
            \"LegacySwitchingMode\": false,\n\
            \"Toggle\": { \"Hotkey\": \"1\", \"Language Hotkey\": null, \"Layout Hotkey\": \"2\" },\n\
            \"RegBackups\": \"C:\\\\hotkeys.reg\",\n\
            \"TipKeys\": \"{AAAA}\",\n\
            \"RimeBackup\": \"C:\\\\rime-bak\",\n\
            \"RimeSettingsExisted\": false\n\
        }";
        let state = WinSetupState::parse_json(ps51_json).unwrap();
        assert_eq!(state.chosen, vec!["zh"]);
        assert_eq!(state.languages.len(), 1);
        assert_eq!(state.languages[0].tips, vec!["0409:00000409"]);
        assert_eq!(state.reg_backups, vec![r"C:\hotkeys.reg"]);
        assert_eq!(state.tip_keys, vec!["{AAAA}"]);
        assert_eq!(state.rime_backup(), Some(r"C:\rime-bak"));
        assert_eq!(state.rime_settings_existed(), Some(false));

        // Round-trip preserves extra legacy fields
        let out = serde_json::to_string_pretty(&state).unwrap();
        let again = WinSetupState::parse_json(&out).unwrap();
        assert_eq!(again.rime_backup(), Some(r"C:\rime-bak"));
        assert_eq!(again.rime_settings_existed(), Some(false));
    }

    #[test]
    fn windows_language_list_planner_and_default_im_actions() {
        assert_eq!(
            parse_win_languages("en,zh,wb,ja").unwrap(),
            vec!["en", "zh", "wb", "ja"]
        );
        assert_eq!(parse_win_languages("zh ja").unwrap(), vec!["zh", "ja"]);
        assert_eq!(parse_win_languages("wb,wb").unwrap(), vec!["wb"]);
        assert!(parse_win_languages("en,fr").is_err());

        let raw_snap = vec![
            WinLangEntry {
                tag: "en-US".into(),
                tips: vec![WIN_EN_TIP.into(), WIN_US_TIP.into(), "0409:00010409".into()],
            },
            WinLangEntry {
                tag: "zh-Hans-CN".into(),
                tips: vec![WIN_ZH_TIP.into(), WIN_WB_TIP.into()],
            },
            WinLangEntry {
                tag: "fr-FR".into(),
                tips: vec!["040C:0000040C".into()],
            },
        ];
        let saved = filter_sebtype_tips(&raw_snap);
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[0].tips, vec![WIN_US_TIP, "0409:00010409"]);
        assert_eq!(saved[1].tag, "fr-FR");

        let want = vec!["en".into(), "zh".into(), "ja".into()];
        let target = compute_win_target_languages(&raw_snap, &saved, &want);
        assert_eq!(
            format_win_languages(&target),
            format!(
                "en-US[{WIN_EN_TIP},0409:00010409] zh-Hans-CN[{WIN_ZH_TIP}] ja[{WIN_JA_TIP}] fr-FR[040C:0000040C]"
            )
        );

        // Both zh and wb share ONE zh-Hans-CN entry in their relative order.
        let both_zh_wb = vec!["en".into(), "zh".into(), "wb".into(), "ja".into()];
        assert_eq!(
            format_win_languages(&compute_win_target_languages(&raw_snap, &saved, &both_zh_wb)),
            format!(
                "en-US[{WIN_EN_TIP},0409:00010409] zh-Hans-CN[{WIN_ZH_TIP},{WIN_WB_TIP}] ja[{WIN_JA_TIP}] fr-FR[040C:0000040C]"
            )
        );
        let both_wb_zh = vec!["en".into(), "wb".into(), "zh".into(), "ja".into()];
        assert_eq!(
            format_win_languages(&compute_win_target_languages(&raw_snap, &saved, &both_wb_zh)),
            format!(
                "en-US[{WIN_EN_TIP},0409:00010409] zh-Hans-CN[{WIN_WB_TIP},{WIN_ZH_TIP}] ja[{WIN_JA_TIP}] fr-FR[040C:0000040C]"
            )
        );
        // Only Wubi enabled (no Pinyin): one zh-Hans-CN entry with WIN_WB_TIP only.
        let wb_only = vec!["en".into(), "wb".into(), "ja".into()];
        assert_eq!(
            format_win_languages(&compute_win_target_languages(&raw_snap, &saved, &wb_only)),
            format!(
                "en-US[{WIN_EN_TIP},0409:00010409] zh-Hans-CN[{WIN_WB_TIP}] ja[{WIN_JA_TIP}] fr-FR[040C:0000040C]"
            )
        );

        // Undo puts saved list back
        let undone = compute_win_target_languages(&target, &saved, &[]);
        assert_eq!(undone, saved);

        // Default IM override migration & undo (including WIN_WB_TIP)
        let (act, log) = compute_default_im_action(false, &want, &[], Some(WIN_US_TIP), None);
        assert_eq!(act, DefaultImAction::Set(WIN_EN_TIP.into()));
        assert!(log.is_some());

        let (act, _) = compute_default_im_action(true, &[], &want, Some(WIN_WB_TIP), None);
        assert_eq!(act, DefaultImAction::Clear);

        let (act, _) =
            compute_default_im_action(true, &[], &want, Some(WIN_EN_TIP), Some(WIN_US_TIP));
        assert_eq!(act, DefaultImAction::Set(WIN_US_TIP.into()));

        // Legacy zh -> wb migration updates WIN_ZH_TIP default override to WIN_WB_TIP.
        let (act, _) =
            compute_default_im_action(false, &wb_only, &["zh".into()], Some(WIN_ZH_TIP), None);
        assert_eq!(act, DefaultImAction::Set(WIN_WB_TIP.into()));
    }

    #[test]
    fn windows_chinese_removal_plan_keeps_dir_when_one_profile_remains() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        // Removing wb while zh stays: only wb profile deleted, shared chinese dir kept.
        assert_eq!(
            plan_chinese_removal(&s(&["wb"]), &s(&["en", "zh", "ja"])),
            ChineseRemovalPlan {
                remove_zh_profile: false,
                remove_wb_profile: true,
                remove_chinese_dir: false,
            }
        );
        // Removing zh while wb stays (including legacy migration): only zh profile deleted, shared dir kept.
        assert_eq!(
            plan_chinese_removal(&s(&["zh"]), &s(&["en", "wb", "ja"])),
            ChineseRemovalPlan {
                remove_zh_profile: true,
                remove_wb_profile: false,
                remove_chinese_dir: false,
            }
        );
        // Removing both zh and wb: shared chinese dir removed.
        assert_eq!(
            plan_chinese_removal(&s(&["zh", "wb"]), &s(&["en", "ja"])),
            ChineseRemovalPlan {
                remove_zh_profile: true,
                remove_wb_profile: true,
                remove_chinese_dir: true,
            }
        );
        // Uninstall when only wb was installed: shared chinese dir removed.
        assert_eq!(
            plan_chinese_removal(&s(&["en", "wb"]), &[]),
            ChineseRemovalPlan {
                remove_zh_profile: false,
                remove_wb_profile: true,
                remove_chinese_dir: true,
            }
        );
    }

    #[test]
    fn windows_configurator_langs_apply_ready_check_and_legacy_wubi_migration() {
        let ms_pinyin =
            "0804:{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}{FA550B04-5AD7-411F-A5AC-CA038EC515D7}";
        let list = |l: &[(&str, &str)]| -> Vec<(String, String)> {
            l.iter()
                .map(|(t, tips)| (t.to_string(), tips.to_string()))
                .collect()
        };
        let on = |v: &[(&str, bool)]| -> Vec<(String, bool)> {
            v.iter().map(|(i, b)| (i.to_string(), *b)).collect()
        };

        // Separate zh and wb detection inside one zh-Hans-CN entry.
        let both = list(&[
            ("en-US", WIN_EN_TIP),
            (
                "zh-Hans-CN",
                &format!("{WIN_WB_TIP},{WIN_ZH_TIP},{ms_pinyin}"),
            ),
            ("ja", WIN_JA_TIP),
        ]);
        assert_eq!(
            win_langs_from_list(&both),
            on(&[("en", true), ("wb", true), ("zh", true), ("ja", true)])
        );

        // Non-SebType Chinese TIP alone leaves both zh and wb off.
        let ms_only = list(&[
            ("en-US", WIN_EN_TIP),
            ("zh-Hans-CN", ms_pinyin),
            ("ja", WIN_JA_TIP),
        ]);
        assert_eq!(
            win_langs_from_list(&ms_only),
            on(&[("en", true), ("ja", true), ("zh", false), ("wb", false)])
        );

        // Applying both zh + wb keeps ONE zh-Hans-CN entry in relative order and preserves ms_pinyin.
        let applied = win_apply_langs(
            &ms_only,
            &on(&[("en", true), ("zh", true), ("wb", true), ("ja", true)]),
        );
        assert_eq!(
            applied,
            list(&[
                ("en-US", WIN_EN_TIP),
                (
                    "zh-Hans-CN",
                    &format!("{WIN_ZH_TIP},{WIN_WB_TIP},{ms_pinyin}"),
                ),
                ("ja", WIN_JA_TIP),
            ])
        );

        // Reordering wb above zh reorders TIPs inside zh-Hans-CN while keeping ms_pinyin.
        let reordered = win_apply_langs(
            &applied,
            &on(&[("en", true), ("wb", true), ("zh", true), ("ja", true)]),
        );
        assert_eq!(
            reordered,
            list(&[
                ("en-US", WIN_EN_TIP),
                (
                    "zh-Hans-CN",
                    &format!("{WIN_WB_TIP},{WIN_ZH_TIP},{ms_pinyin}"),
                ),
                ("ja", WIN_JA_TIP),
            ])
        );

        // Dragging zh, ja, wb on Windows groups zh and wb under zh-Hans-CN, so reading the
        // resulting list back normalizes immediately to zh, wb, ja (matching Windows order).
        let split_drag = win_apply_langs(
            &applied,
            &on(&[("zh", true), ("ja", true), ("wb", true), ("en", false)]),
        );
        assert_eq!(
            win_langs_from_list(&split_drag),
            on(&[("zh", true), ("wb", true), ("ja", true), ("en", false)])
        );

        // Turning both zh and wb off preserves non-SebType Chinese TIPs (ms_pinyin),
        // or drops zh-Hans-CN when it had only SebType TIPs.
        let kept_ms = win_apply_langs(
            &applied,
            &on(&[("en", true), ("ja", true), ("zh", false), ("wb", false)]),
        );
        assert_eq!(
            kept_ms,
            list(&[
                ("en-US", WIN_EN_TIP),
                ("ja", WIN_JA_TIP),
                ("zh-Hans-CN", ms_pinyin),
            ])
        );
        let pure_sebtype = list(&[
            ("en-US", WIN_EN_TIP),
            ("zh-Hans-CN", &format!("{WIN_ZH_TIP},{WIN_WB_TIP}")),
            ("ja", WIN_JA_TIP),
        ]);
        let dropped_zh = win_apply_langs(
            &pure_sebtype,
            &on(&[("en", true), ("ja", true), ("zh", false), ("wb", false)]),
        );
        assert_eq!(
            dropped_zh,
            list(&[("en-US", WIN_EN_TIP), ("ja", WIN_JA_TIP)])
        );

        // Ready check (`win_with_text_service`) for wb alongside zh.
        let chosen_both = vec!["en".into(), "zh".into(), "wb".into(), "ja".into()];
        assert_eq!(win_with_text_service(&pure_sebtype, &chosen_both), None);
        assert_eq!(
            win_with_text_service(&ms_only, &chosen_both),
            Some(list(&[
                ("en-US", WIN_EN_TIP),
                (
                    "zh-Hans-CN",
                    &format!("{WIN_ZH_TIP},{WIN_WB_TIP},{ms_pinyin}"),
                ),
                ("ja", WIN_JA_TIP),
            ]))
        );
        assert_eq!(
            win_with_text_service(&list(&[("en-US", WIN_EN_TIP)]), &["en".into(), "wb".into()]),
            Some(list(&[("en-US", WIN_EN_TIP), ("zh-Hans-CN", WIN_WB_TIP)]))
        );

        // Legacy Scheme=wubi86 migration on Windows list and setup want.
        let legacy_list = list(&[
            ("en-US", WIN_EN_TIP),
            ("zh-Hans-CN", &format!("{WIN_ZH_TIP},{ms_pinyin}")),
            ("ja", WIN_JA_TIP),
        ]);
        assert_eq!(
            win_migrate_legacy_wubi_list(&legacy_list),
            Some(list(&[
                ("en-US", WIN_EN_TIP),
                ("zh-Hans-CN", &format!("{WIN_WB_TIP},{ms_pinyin}")),
                ("ja", WIN_JA_TIP),
            ]))
        );
        // No-op if WIN_WB_TIP is already present.
        assert_eq!(win_migrate_legacy_wubi_list(&both), None);

        let snap_zh_only = vec![WinLangEntry {
            tag: "zh-Hans-CN".into(),
            tips: vec![WIN_ZH_TIP.into()],
        }];
        let (eff, migrated) = migrate_win_legacy_wubi_want(
            &["en".into(), "zh".into(), "ja".into()],
            "[Chinese]\nScheme=wubi86\n",
            &snap_zh_only,
        );
        assert!(migrated);
        assert_eq!(eff, vec!["en", "wb", "ja"]);

        // Partial-failure rerun: Set-WinUserLanguageList already swapped WIN_ZH_TIP -> WIN_WB_TIP,
        // while sebtype.conf still has Scheme=wubi86. Must still map zh -> wb.
        let snap_wb_only = vec![WinLangEntry {
            tag: "zh-Hans-CN".into(),
            tips: vec![WIN_WB_TIP.into()],
        }];
        let (eff_rerun, migrated_rerun) = migrate_win_legacy_wubi_want(
            &["en".into(), "zh".into(), "ja".into()],
            "[Chinese]\nScheme=wubi86\n",
            &snap_wb_only,
        );
        assert!(migrated_rerun);
        assert_eq!(eff_rerun, vec!["en", "wb", "ja"]);

        // When both WIN_ZH_TIP and WIN_WB_TIP are already present, migration keeps both.
        let snap_both = vec![WinLangEntry {
            tag: "zh-Hans-CN".into(),
            tips: vec![WIN_ZH_TIP.into(), WIN_WB_TIP.into()],
        }];
        let (eff_both, migrated_both) = migrate_win_legacy_wubi_want(
            &["en".into(), "zh".into(), "ja".into()],
            "[Chinese]\nScheme=wubi86\n",
            &snap_both,
        );
        assert!(migrated_both);
        assert_eq!(eff_both, vec!["en", "zh", "wb", "ja"]);
    }

    #[test]
    fn windows_upgrade_preserves_configurator_wubi_and_migrated_wubi() {
        let s = |a: &[&str]| -> Vec<String> { a.iter().map(|x| (*x).to_string()).collect() };
        let on = |v: &[(&str, bool)]| -> Vec<(String, bool)> {
            v.iter().map(|(i, b)| (i.to_string(), *b)).collect()
        };

        // Inno Selected Tasks parsing ignores non-language tasks like desktopicon.
        assert_eq!(
            parse_inno_selected_tasks("en,zh,ja,desktopicon"),
            s(&["en", "zh", "ja"])
        );

        // (a) User turned on Wubi in Configurator -> setup.json's Chosen records wb.
        // A later upgrade without explicit /TASKS carries Chosen forward instead of Inno's en,zh,ja.
        let all_on = on(&[("en", true), ("zh", true), ("wb", true), ("ja", true)]);
        let persisted_chosen = win_chosen_from_langs(&all_on);
        assert_eq!(persisted_chosen, s(&["en", "zh", "wb", "ja"]));
        let upgrade_keep_wb = resolve_win_user_want(
            &[],
            &persisted_chosen,
            &s(&["en", "zh", "ja"]),
            "[Chinese]\nTraditional=false\n",
            &[],
        );
        assert_eq!(upgrade_keep_wb, s(&["en", "zh", "wb", "ja"]));

        // Explicit /TASKS="en,zh" still overrides and drops wb (as round2-drop-wubi expects).
        let explicit_drop_wb = resolve_win_user_want(
            &s(&["en", "zh"]),
            &persisted_chosen,
            &s(&["en", "zh", "ja"]),
            "[Chinese]\nTraditional=false\n",
            &[],
        );
        assert_eq!(explicit_drop_wb, s(&["en", "zh"]));

        // (b) Legacy Scheme=wubi86 user migrates zh -> wb on first upgrade, stripping Scheme= and
        // writing Chosen=["en", "wb", "ja"]; a later standalone upgrade (no /TASKS, stale Inno
        // tasks en,zh,ja, Scheme= already stripped) keeps ["en", "wb", "ja"].
        let snap_before = vec![WinLangEntry {
            tag: "zh-Hans-CN".into(),
            tips: vec![WIN_ZH_TIP.into()],
        }];
        let first_upgrade = resolve_win_user_want(
            &[],
            &s(&["en", "zh", "ja"]),
            &s(&["en", "zh", "ja"]),
            "[Chinese]\nScheme=wubi86\n",
            &snap_before,
        );
        assert_eq!(first_upgrade, s(&["en", "wb", "ja"]));

        let snap_after = vec![WinLangEntry {
            tag: "zh-Hans-CN".into(),
            tips: vec![WIN_WB_TIP.into()],
        }];
        let later_upgrade = resolve_win_user_want(
            &[],
            &first_upgrade,
            &s(&["en", "zh", "ja"]),
            "[Chinese]\nTraditional=false\n",
            &snap_after,
        );
        assert_eq!(later_upgrade, s(&["en", "wb", "ja"]));
    }

    #[test]
    fn windows_unsynced_words_keep_restore_and_legacy_backup_cleanup() {
        let dir = test_tmp("win-words");
        let zh = dir.join("SebType/chinese");
        let ja = dir.join("SebType/japanese");
        let rime = dir.join("Rime");
        let mozc = dir.join("Mozc");
        let unsynced = dir.join("unsynced");
        let rime_bak = dir.join("old-rime-backup");

        fs::create_dir_all(&zh).unwrap();
        fs::create_dir_all(&ja).unwrap();
        fs::create_dir_all(&rime).unwrap();
        fs::create_dir_all(&rime_bak).unwrap();
        fs::write(zh.join("zh_learned.tsv"), "zh-word").unwrap();
        fs::write(ja.join("ja_learned.tsv"), "ja-word").unwrap();
        fs::write(rime.join("live.txt"), "live-rime").unwrap();
        fs::write(rime_bak.join("orig.txt"), "orig-rime").unwrap();

        let mut state = WinSetupState::default();
        state.extra.insert(
            "RimeBackup".into(),
            serde_json::Value::String(rime_bak.display().to_string()),
        );

        // Sync failed (unsent = true): words moved into unsynced\ and pre-SebType RimeBackup restored!
        let (zh_desc, zh_kept) = remove_zh_words(&state, &zh, &rime, &unsynced, true).unwrap();
        assert!(zh_kept);
        assert!(zh_desc.contains("not synced"));
        assert!(!zh.exists());
        assert!(unsynced.join("Chinese/zh_learned.tsv").is_file());
        assert!(unsynced.join("Rime/live.txt").is_file());
        assert!(rime.join("orig.txt").is_file());

        let (_ja_desc, ja_kept) = remove_ja_words(&state, &ja, &mozc, &unsynced, true).unwrap();
        assert!(ja_kept);
        assert!(unsynced.join("Japanese/ja_learned.tsv").is_file());

        // Re-selecting Japanese restores Japanese words and leaves Chinese kept in unsynced\
        let mut stopped = Vec::new();
        let restored = restore_unsynced_words(
            &unsynced,
            &["ja".to_string()],
            &zh,
            &rime,
            &ja,
            &mozc,
            |lang| stopped.push(lang.to_string()),
        )
        .unwrap();
        assert_eq!(stopped, vec!["ja"]);
        assert_eq!(restored.len(), 1);
        assert_eq!(
            fs::read_to_string(ja.join("ja_learned.tsv")).unwrap(),
            "ja-word"
        );
        assert!(!unsynced.join("Japanese").exists());
        assert!(unsynced.join("Chinese/zh_learned.tsv").is_file());

        // Sync succeeded (unsent = false): words are deleted directly
        let (ja_desc, ja_kept) = remove_ja_words(&state, &ja, &mozc, &unsynced, false).unwrap();
        assert!(!ja_kept);
        assert_eq!(ja_desc, "deleted");
        assert!(!ja.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_update_check_task_xml_escapes_paths_and_user() {
        let xml = update_check_task_xml(
            Path::new(r"C:\Program Files\A&B\sebtype-configurator.exe"),
            r"DOMAIN\user<1>",
        );
        assert!(xml.contains("<UserId>DOMAIN\\user&lt;1&gt;</UserId>"));
        assert!(xml.contains(
            "<Command>C:\\Program Files\\A&amp;B\\sebtype-configurator.exe</Command><Arguments>--check-updates</Arguments>"
        ));
        assert!(xml.contains("<DaysInterval>1</DaysInterval>"));
    }

    #[test]
    fn windows_sync_before_removal_migrates_first_and_marks_unsent_on_migration_error() {
        use std::cell::RefCell;
        let order = RefCell::new(Vec::new());
        let (unsent, code) = sync_before_removal_with(
            || {
                order.borrow_mut().push("migrate");
                Ok(())
            },
            || {
                order.borrow_mut().push("sync");
                Ok(())
            },
        );
        assert_eq!(*order.borrow(), vec!["migrate", "sync"]);
        assert!(!unsent && code == 0);

        // Migration failure must mark words unsent even if sync succeeds so unmigrated legacy words stay safe.
        let (unsent, code) =
            sync_before_removal_with(|| Err(io::Error::other("corrupt leveldb")), || Ok(()));
        assert!(unsent && code == 1);

        // Sync failure marks words unsent.
        let (unsent, code) = sync_before_removal_with(|| Ok(()), || Err(()));
        assert!(unsent && code == 1);
    }

    #[test]
    fn windows_remove_words_refuses_to_delete_live_data_when_legacy_backup_missing() {
        let dir = test_tmp("win-missing-backup");
        let zh = dir.join("SebType/chinese");
        let ja = dir.join("SebType/japanese");
        let rime = dir.join("Rime");
        let mozc = dir.join("Mozc");
        let unsynced = dir.join("unsynced");
        fs::create_dir_all(&zh).unwrap();
        fs::create_dir_all(&ja).unwrap();
        fs::create_dir_all(&rime).unwrap();
        fs::create_dir_all(&mozc).unwrap();
        fs::write(zh.join("zh_learned.tsv"), "zh").unwrap();
        fs::write(rime.join("live.txt"), "rime").unwrap();
        fs::write(ja.join("ja_learned.tsv"), "ja").unwrap();
        fs::write(mozc.join("user_dictionary.db"), "mozc").unwrap();

        let mut state = WinSetupState::default();
        state.extra.insert(
            "RimeBackup".into(),
            serde_json::Value::String(dir.join("nonexistent-rime-bak").display().to_string()),
        );
        state.extra.insert(
            "MozcBackup".into(),
            serde_json::Value::String(dir.join("nonexistent-mozc-bak").display().to_string()),
        );

        let err = remove_zh_words(&state, &zh, &rime, &unsynced, false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(
            zh.join("zh_learned.tsv").is_file(),
            "live zh data must remain intact"
        );
        assert!(
            rime.join("live.txt").is_file(),
            "live rime data must remain intact"
        );

        let err = remove_ja_words(&state, &ja, &mozc, &unsynced, false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(
            ja.join("ja_learned.tsv").is_file(),
            "live ja data must remain intact"
        );
        assert!(
            mozc.join("user_dictionary.db").is_file(),
            "live mozc data must remain intact"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
