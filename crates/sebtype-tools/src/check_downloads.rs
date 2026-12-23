//! Fails on a download in the repository that isn't capped at 300 Mbit/s (#365).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use regex::Regex;

const CAP: f64 = (35 * 1024 * 1024) as f64; // bytes/s: 35 MiB, ~294 Mbit/s
const POWERSHELL: &[&str] = &[".ps1", ".psm1", ".yml", ".yaml"];
const DOWNLOADERS: &[&str] = &["curl", "curl.exe", "wget", "wget.exe"];
const UNCAPPABLE: &[&str] = &["invoke-webrequest", "iwr", "invoke-restmethod", "irm"];
const NOT_DOWNLOADS: &[&str] = &["--version", "-V", "--help", "-h"];
const PREFIXES: &[&str] = &[
    "-", "run:", "!", "sudo", "env", "exec", "command", "time", "nice", "xargs", "then", "do",
    "else", "if", "while", "until",
];

fn via_variable_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^\$\{?\w*(curl|wget)").unwrap())
}

fn assign_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\w+=").unwrap())
}

fn size_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(\d+(?:\.\d+)?)([kmg]?)$").unwrap())
}

fn is_powershell(path: &str) -> bool {
    POWERSHELL.iter().any(|ext| path.ends_with(ext))
}

fn splitlines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                out.push(&text[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                out.push(&text[start..i]);
                i += 1;
                if i < bytes.len() && bytes[i] == b'\n' {
                    i += 1;
                }
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < bytes.len() {
        out.push(&text[start..]);
    }
    out
}

/// `(first_line_number, line)` with continuation lines (`\`, and PowerShell's `` ` ``) joined.
pub fn logical_lines(path: &str, text: &str) -> Vec<(usize, String)> {
    let ps = is_powershell(path);
    let mut out = Vec::new();
    let mut joined = String::new();
    let mut start: Option<usize> = None;

    for (idx, line) in splitlines(text).into_iter().enumerate() {
        let n = idx + 1;
        if start.is_none() {
            start = Some(n);
        }
        if line.ends_with('\\') || (ps && line.ends_with('`')) {
            joined.push_str(&line[..line.len() - 1]);
            joined.push(' ');
            continue;
        }
        let mut combined = String::with_capacity(joined.len() + line.len());
        combined.push_str(&joined);
        combined.push_str(line);
        out.push((start.unwrap(), combined));
        joined.clear();
        start = None;
    }
    if !joined.is_empty() {
        out.push((start.unwrap(), joined));
    }
    out
}

fn block_end(chars: &[char], i: usize) -> usize {
    let opener = chars[i];
    let closer = if opener == '(' { ')' } else { '}' };
    let mut depth: isize = 0;
    for (j, &ch) in chars.iter().enumerate().skip(i) {
        if ch == opener {
            depth += 1;
        } else if ch == closer {
            depth -= 1;
        }
        if depth == 0 {
            return j + 1;
        }
    }
    chars.len()
}

/// Split a logical line into commands (lists of words), matching `tools/check-downloads.py`.
pub fn commands(line: &str, powershell: bool) -> Vec<Vec<String>> {
    let chars: Vec<char> = line.chars().collect();
    let escape = if powershell { '`' } else { '\\' };
    let is_end = |c: char| -> bool {
        matches!(c, ';' | '&' | '|' | '(' | ')' | '{' | '}') || (!powershell && c == '`')
    };

    let mut cmds: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut inner: Vec<String> = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c == '$' && quote != Some('\'') && matches!(chars.get(i + 1), Some('(' | '{')) {
            let j = block_end(&chars, i + 1);
            if chars[i + 1] == '(' {
                let end = j.saturating_sub(1);
                if end > i + 2 {
                    inner.push(chars[i + 2..end].iter().collect());
                } else {
                    inner.push(String::new());
                }
            }
            let w = word.get_or_insert_with(String::new);
            for &ch in &chars[i..j] {
                w.push(ch);
            }
            i = j;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else if c == escape && q == '"' {
                i += 1;
                if let Some(&nc) = chars.get(i) {
                    word.get_or_insert_with(String::new).push(nc);
                }
            } else {
                word.get_or_insert_with(String::new).push(c);
            }
        } else if c == escape {
            i += 1;
            let w = word.get_or_insert_with(String::new);
            if let Some(&nc) = chars.get(i) {
                w.push(nc);
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
            word.get_or_insert_with(String::new);
        } else if c.is_whitespace() || is_end(c) || (c == '#' && word.is_none()) {
            if let Some(w) = word.take() {
                words.push(w);
            }
            if c == '#' {
                break;
            }
            if is_end(c) && !words.is_empty() {
                cmds.push(std::mem::take(&mut words));
            }
        } else {
            word.get_or_insert_with(String::new).push(c);
        }
        i += 1;
    }
    if let Some(w) = word.take() {
        words.push(w);
    }
    if !words.is_empty() {
        cmds.push(words);
    }

    // A quoted word with spaces may hold commands of its own: bash -c "...".
    for cmd in &cmds {
        for w in cmd {
            if w.contains(' ') && w != line {
                inner.push(w.clone());
            }
        }
    }
    for text in inner {
        cmds.extend(commands(&text, powershell));
    }
    cmds
}

fn command_word(cmd: &[String]) -> Option<usize> {
    let mut i = 0;
    while i < cmd.len() {
        if PREFIXES.contains(&cmd[i].as_str()) || assign_re().is_match(&cmd[i]) {
            i += 1;
        } else if cmd.get(i + 1).map(|s| s.as_str()) == Some("=") {
            i += 2;
        } else {
            return Some(i);
        }
    }
    None
}

fn capped(name: &str, args: &[String]) -> bool {
    let mut rate: Option<&str> = None; // the last --limit-rate wins
    for (i, arg) in args.iter().enumerate() {
        if arg == "--limit-rate" {
            rate = Some(args.get(i + 1).map(|s| s.as_str()).unwrap_or(""));
        } else if let Some(val) = arg.strip_prefix("--limit-rate=") {
            rate = Some(if name.starts_with("wget") { val } else { "" });
        }
    }
    let Some(caps) = size_re().captures(rate.unwrap_or("")) else {
        return false;
    };
    let Ok(num) = caps[1].parse::<f64>() else {
        return false;
    };
    let unit = caps[2].to_ascii_lowercase();
    let mult = match unit.as_str() {
        "" => 1.0,
        "k" => 1024.0,
        "m" => 1024.0 * 1024.0,
        "g" => 1024.0 * 1024.0 * 1024.0,
        _ => return false,
    };
    let bytes_per_sec = num * mult;
    bytes_per_sec > 0.0 && bytes_per_sec <= CAP
}

pub fn problems(path: &str, text: &str) -> Vec<(usize, String)> {
    let ps = is_powershell(path);
    let mut seen: HashSet<(usize, String)> = HashSet::new();
    let mut out = Vec::new();
    for (n, line) in logical_lines(path, text) {
        for cmd in commands(&line, ps) {
            let Some(i) = command_word(&cmd) else {
                continue;
            };
            let word = &cmd[i];
            let args = &cmd[i + 1..];
            let name = word.to_ascii_lowercase();
            let why = if via_variable_re().is_match(word) {
                "curl or wget through a variable: call it by name, with --limit-rate".to_string()
            } else if UNCAPPABLE.contains(&name.as_str()) && !args.is_empty() {
                format!("{word} can't be capped: use curl.exe --limit-rate 35M")
            } else if DOWNLOADERS.contains(&name.as_str())
                && !args.is_empty()
                && !NOT_DOWNLOADS.contains(&args[0].as_str())
                && !capped(&name, args)
            {
                format!("{word} without --limit-rate of 35M or less")
            } else {
                continue;
            };
            if seen.insert((n, why.clone())) {
                out.push((n, why));
            }
        }
    }
    out
}

pub const SELF_TEST: &[(&str, &str, bool)] = &[
    (
        "a.sh",
        "curl --limit-rate 35M -fsSL -o x https://e/x",
        false,
    ),
    ("a.sh", "curl -fsSL -o x https://e/x", true),
    ("a.sh", "curl \\\n  -fsSL -o x https://e/x", true),
    (
        "a.sh",
        "curl \\\n  --limit-rate 35M -fsSL -o x https://e/x",
        false,
    ),
    ("a.ps1", "curl.exe `\n  -sfL -o $f $u", true),
    (
        "a.ps1",
        "curl.exe `\n  --limit-rate 35M -sfL -o $f $u",
        false,
    ),
    ("a.ps1", "Invoke-Webrequest $u -OutFile $f", true),
    ("a.ps1", "$x = (iwr 'https://e/x')", true),
    (
        "a.sh",
        "curl=curl\n\"$curl\" --limit-rate 35M https://e/x",
        true,
    ),
    ("a.sh", "\"${curl[@]}\" https://e/x", true),
    ("a.sh", "curl --limit-rate 0 -fsSL https://e/x", true),
    ("a.sh", "curl --limit-rate 36M https://e/x", true),
    ("a.sh", "curl --limit-rate 100k https://e/x", false),
    ("a.sh", "curl --limit-rate \"$rate\" https://e/x", true),
    (
        "a.sh",
        "curl -fsSL https://e/x  # add --limit-rate later",
        true,
    ),
    (
        "a.sh",
        "curl -fsSL https://e/x \\\n  # --limit-rate 35M",
        true,
    ),
    ("a.sh", "wget --limit-rate=35m \"$u\"", false),
    ("a.sh", "wget --limit-rate=1g \"$u\"", true),
    ("a.sh", "curl --limit-rate=35M https://e/x", true),
    (
        "a.sh",
        "curl --limit-rate 35M -fsSL \"$1\" | ${4:-cat} > f",
        false,
    ),
    ("a.sh", "curl -fsSL a | wget --limit-rate=1m b", true),
    ("a.sh", "bash -c \"curl -fsSL https://e/x\"", true),
    ("a.sh", "for x in python3 curl unzip; do :; done", false),
    ("a.sh", "# curl ... -o FILE URL", false),
    ("a.md", "It needs Python and curl, and the sources.", false),
    ("a.ps1", "CURL.EXE -sfL -o $f $u", true),
    ("a.ps1", "Curl.Exe -sfL -o $f $u", true),
    (
        "a.sh",
        "curl --limit-rate 35M --limit-rate 0 https://e/x",
        true,
    ),
    (
        "a.sh",
        "curl -H \"X-Note: --limit-rate 35M\" https://e/x",
        true,
    ),
    (
        "a.sh",
        "curl \"https://example.com/?a=1&b=2\" --limit-rate 35M",
        false,
    ),
    (
        "a.sh",
        "curl -H \"X-Tag: a #b\" --limit-rate 35M https://e/x",
        false,
    ),
    (
        "a.ps1",
        "curl.exe -H \"X-Tag: a #b\" --limit-rate 35M $u",
        false,
    ),
    ("a.sh", "f=$(curl -fsSL \"$u\")", true),
    ("a.sh", "f=\"$(curl --limit-rate 35M -fsSL \"$u\")\"", false),
    (
        "a.sh",
        "curl --limit-rate 35M -o \"$curl_output\" \"$url\"",
        false,
    ),
    ("a.sh", "curl $(cat url.txt) --limit-rate 35M", false),
    ("a.sh", "curl \"$(cat url.txt)\" --limit-rate 35M", false),
    ("a.sh", "curl -o ${out} --limit-rate 35M $u", false),
    (
        "a.sh",
        "curl example.com/archive.tar.gz -o archive.tar.gz",
        true,
    ),
    ("a.sh", "wget example.com/archive.tar.gz", true),
    ("a.sh", "curl --version", false),
    ("a.sh", "sudo curl example.com/x", true),
    ("a.ps1", "$x = curl.exe example.com/x", true),
    ("a.yml", "      - run: curl -fsSL https://e/x", true),
    (
        "a.yml",
        "      - run: dnf install -q -y git curl unzip",
        false,
    ),
];

fn repo_root() -> Result<PathBuf, String> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git rev-parse --show-toplevel failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(PathBuf::from(s))
}

pub fn check_repo(root: &Path) -> Result<Vec<String>, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["grep", "-lzIiE", "curl|wget|invoke-|iwr|irm"])
        .output()
        .map_err(|e| format!("failed to run git grep: {e}"))?;
    if !out.status.success() && out.status.code() != Some(1) {
        return Err(format!(
            "git grep failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let mut found = Vec::new();
    for raw_name in out.stdout.split(|&b| b == 0) {
        if raw_name.is_empty() {
            continue;
        }
        let Ok(name) = std::str::from_utf8(raw_name) else {
            continue;
        };
        if name == "tools/check-downloads.py"
            || name == "crates/sebtype-tools/src/check_downloads.rs"
        {
            continue;
        }
        let path = root.join(name);
        if !path.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        for (n, why) in problems(name, &text) {
            found.push(format!("{name}:{n}: {why}"));
        }
    }
    Ok(found)
}

pub fn run(args: &[String]) -> i32 {
    if args.len() == 1 && args[0] == "--self-test" {
        let mut wrong = 0;
        for &(file, text, fails) in SELF_TEST {
            if !problems(file, text).is_empty() != fails {
                println!("FAIL check-downloads-self-test: {file}: {text:?}");
                wrong += 1;
            }
        }
        if wrong > 0 {
            return 1;
        }
        println!("PASS check-downloads-self-test");
        return 0;
    }
    if !args.is_empty() {
        eprintln!("Usage: sebtype-tools check-downloads [--self-test]");
        return 2;
    }
    let root = match repo_root() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("check-downloads: {e}");
            return 1;
        }
    };
    let found = match check_repo(&root) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("check-downloads: {e}");
            return 1;
        }
    };
    if !found.is_empty() {
        println!("FAIL downloads-capped:");
        for line in found {
            println!("{line}");
        }
        return 1;
    }
    println!("PASS downloads-capped");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_test_cases_all_pass() {
        for &(file, text, fails) in SELF_TEST {
            let got = problems(file, text);
            assert_eq!(
                !got.is_empty(),
                fails,
                "case {file}: {text:?} -> got {got:?}, expected fails={fails}"
            );
        }
    }

    #[test]
    fn catches_uncapped_download_and_exact_messages() {
        let p = problems("deploy.sh", "curl -fsSL https://example.com/a.tar.gz");
        assert_eq!(
            p,
            vec![(1, "curl without --limit-rate of 35M or less".to_string())]
        );
        let p = problems("deploy.ps1", "Invoke-WebRequest https://example.com/x");
        assert_eq!(
            p,
            vec![(
                1,
                "Invoke-WebRequest can't be capped: use curl.exe --limit-rate 35M".to_string()
            )]
        );
        let p = problems("deploy.sh", "\"$my_curl\" https://example.com/x");
        assert_eq!(
            p,
            vec![(
                1,
                "curl or wget through a variable: call it by name, with --limit-rate".to_string()
            )]
        );
    }

    #[test]
    fn unicode_in_lines_does_not_panic() {
        let p = problems(
            "a.sh",
            "# 中文注释\ncurl --limit-rate 35M -fsSL \"https://e/日本語\" # 日本語\n",
        );
        assert!(p.is_empty());
    }
}
