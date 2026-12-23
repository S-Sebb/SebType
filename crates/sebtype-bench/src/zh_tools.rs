//! Chinese harness helper tools:
//! exact ports of `android/test/chinese-lm/{check_sets,make_slips,tune_fix}.py`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use crate::py_compat::{find_repo_root, py_repr, PyRandom};
use crate::zh_dict_meta::{
    can_spell_exact, can_spell_fuzzy, can_spell_mixed_abbr, load_zh_dict_meta,
    word_matches_dict_reading, ZhDictMeta,
};
use crate::zh_score::{load_manifest, ManifestEntry};

// ---------------------------------------------------------------------------
// check_sets (android/test/chinese-lm/check_sets.py)
// ---------------------------------------------------------------------------

pub fn run_check_sets(dev_dir_arg: Option<&Path>) -> Result<(String, i32), String> {
    let repo = find_repo_root();
    let here = repo.join("android/test/chinese-lm");
    let sets = here.join("sets");
    let zh_dict = repo.join("data/chinese/zh.dict");
    let manifest_path = sets.join("manifest.tsv");

    let dev_default = here.join("dev");
    let dev_dir = dev_dir_arg.unwrap_or(&dev_default);

    let (manifest, _) = load_manifest(&manifest_path);
    let dict_meta = if zh_dict.exists() {
        load_zh_dict_meta(&zh_dict)
    } else {
        None
    };
    let char_reads = dict_meta.as_ref().map(|d| &d.char_reads);

    let mut errors: Vec<String> = Vec::new();
    if manifest.is_empty() {
        errors.push(format!(
            "manifest is missing or empty: {}",
            manifest_path.display()
        ));
    }
    let mut seen_files: HashSet<String> = HashSet::new();

    for entry in &manifest {
        let f = sets.join(&entry.file);
        let ok_file = f.is_file() && fs::metadata(&f).map(|m| m.len() > 0).unwrap_or(false);
        if !ok_file {
            errors.push(format!(
                "missing or empty manifest set file: {}",
                f.display()
            ));
            continue;
        }
        if !seen_files.insert(entry.file.clone()) {
            continue;
        }
        let role = entry.role.as_str();
        let name = entry.name.as_str();
        let text = fs::read_to_string(&f).map_err(|e| format!("{}: {}", f.display(), e))?;
        let rows: Vec<Vec<&str>> = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.split('\t').collect())
            .collect();

        if matches!(name, "chat-daily" | "sent-chat" | "long-chat") {
            for (idx, r) in rows.iter().enumerate() {
                let (ctx, tgt) = (r[0], r[2]);
                let has_filler = |s: &str| s.contains('呃') || s.contains('嗯');
                if has_filler(tgt) || has_filler(ctx) {
                    errors.push(format!(
                        "{}:{} ASR filler in {}/{}",
                        entry.file,
                        idx + 1,
                        py_repr(ctx),
                        py_repr(tgt)
                    ));
                }
                if ctx.is_empty() && (tgt.contains('她') || tgt.contains('它')) {
                    errors.push(format!(
                        "{}:{} empty-ctx pronoun ambiguity in {}",
                        entry.file,
                        idx + 1,
                        py_repr(tgt)
                    ));
                }
            }
        }

        if let Some(cr) = char_reads {
            if matches!(
                role,
                "chat"
                    | "spoken"
                    | "compounds"
                    | "exact_protect"
                    | "three_syl"
                    | "fuzzy_on_exact"
                    | "ctx_long"
                    | "multiturn"
            ) {
                for (idx, r) in rows.iter().enumerate() {
                    let (keys, tgt) = (r[1], r[2]);
                    if !can_spell_exact(tgt, keys, cr) {
                        errors.push(format!(
                            "{}:{} invalid reading {} for {}",
                            entry.file,
                            idx + 1,
                            py_repr(keys),
                            py_repr(tgt)
                        ));
                    }
                }
            }

            if role == "ctx_disambig" {
                for (idx, r) in rows.iter().enumerate() {
                    let (keys, tgt) = (r[1], r[2]);
                    let note = r.get(3).copied().unwrap_or("");
                    if note.contains("tag=abbr") {
                        let k_chars: Vec<char> = keys.chars().collect();
                        let t_chars: Vec<char> = tgt.chars().collect();
                        let bad = k_chars.len() != t_chars.len()
                            || t_chars.iter().zip(&k_chars).any(|(&ch_t, &ch_k)| {
                                !cr.get(&ch_t)
                                    .is_some_and(|rds| rds.iter().any(|rd| rd.starts_with(ch_k)))
                            });
                        if bad {
                            errors.push(format!(
                                "{}:{} invalid abbr {} for {}",
                                entry.file,
                                idx + 1,
                                py_repr(keys),
                                py_repr(tgt)
                            ));
                        }
                    } else if !can_spell_exact(tgt, keys, cr) {
                        errors.push(format!(
                            "{}:{} invalid reading {} for {}",
                            entry.file,
                            idx + 1,
                            py_repr(keys),
                            py_repr(tgt)
                        ));
                    }
                }
            }
        }

        if role == "ninekey" {
            for (idx, r) in rows.iter().enumerate() {
                let keys = r[1];
                if keys.is_empty() || !keys.chars().all(|c| "23456789'".contains(c)) {
                    errors.push(format!(
                        "{}:{} invalid 9-key digits {}",
                        entry.file,
                        idx + 1,
                        py_repr(keys)
                    ));
                }
            }
        }

        if matches!(
            name,
            "chat-daily"
                | "chat-spoken"
                | "compounds-in-phrase"
                | "exact-protect"
                | "three-syl"
                | "fuzzy-on-exact"
                | "ninekey-chat"
                | "user-learn"
        ) {
            let df = dev_dir.join(format!("dev-{}", entry.file));
            if !df.is_file() {
                errors.push(format!("missing dev mirror: {}", df.display()));
            } else {
                let test_tgts: HashSet<&str> = rows.iter().map(|r| r[2]).collect();
                let df_text =
                    fs::read_to_string(&df).map_err(|e| format!("{}: {}", df.display(), e))?;
                let dev_tgts: HashSet<&str> = df_text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .filter_map(|l| l.split('\t').nth(2))
                    .collect();
                let mut shared: Vec<&str> = test_tgts.intersection(&dev_tgts).copied().collect();
                if !shared.is_empty() {
                    shared.sort();
                    let sample = shared[..shared.len().min(5)]
                        .iter()
                        .map(|s| py_repr(s))
                        .collect::<Vec<_>>()
                        .join(", ");
                    errors.push(format!(
                        "{} shares {} targets with {}: [{}]",
                        entry.file,
                        shared.len(),
                        df.file_name().unwrap().to_string_lossy(),
                        sample
                    ));
                }
            }
        }
    }

    let mut out = String::new();
    if !errors.is_empty() {
        for e in errors.iter().take(30) {
            let _ = writeln!(out, "FAIL {}", e);
        }
        let _ = writeln!(out, "Total errors: {}", errors.len());
        return Ok((out, 1));
    }
    let _ = writeln!(
        out,
        "PASS check_sets: {} manifest entries ({} files) validated cleanly",
        manifest.len(),
        seen_files.len()
    );
    Ok((out, 0))
}

// ---------------------------------------------------------------------------
// audit_sets (sebtype-score zh-audit-sets)
// ---------------------------------------------------------------------------

const BANNED_STUTTERS_AND_FRAGS: &[&str] = &[
    "其其实",
    "也也是",
    "都都是",
    "那辘那啥",
    "往好的一好的",
    "帐户",
];

fn validate_taps_note(keys: &str, note: &str) -> Result<(), String> {
    let Some((_, raw_taps)) = note.split_once("taps=") else {
        return Err("missing taps= coordinate field".to_owned());
    };
    let pts: Vec<&str> = raw_taps.split(';').filter(|s| !s.is_empty()).collect();
    if pts.len() != keys.len() {
        return Err(format!(
            "taps count {} != keys len {}",
            pts.len(),
            keys.len()
        ));
    }
    for pt in pts {
        let Some((xs, ys)) = pt.split_once(',') else {
            return Err(format!("malformed tap coord {}", py_repr(pt)));
        };
        let x: i32 = xs
            .parse()
            .map_err(|_| format!("invalid tap x {}", py_repr(xs)))?;
        let y: i32 = ys
            .parse()
            .map_err(|_| format!("invalid tap y {}", py_repr(ys)))?;
        if !(0..=1080).contains(&x) || !(0..=720).contains(&y) {
            return Err(format!("tap ({x},{y}) out of 1080x720 bounds"));
        }
    }
    Ok(())
}

pub fn audit_manifest_entries(manifest: &[ManifestEntry]) -> Vec<String> {
    let mut errors = Vec::new();
    if manifest.is_empty() {
        errors.push("manifest has 0 entries".to_owned());
        return errors;
    }
    for e in manifest {
        let opts: Vec<&str> = e.extra_opts.split_whitespace().collect();
        match e.role.as_str() {
            "touch_exact" | "touch_slips" if !opts.contains(&"phoneTouch=1") => {
                errors.push(format!(
                    "manifest entry {} (role={}) missing required extraOpts phoneTouch=1",
                    e.name, e.role
                ));
            }
            "rare_recall"
                if !opts.iter().any(|o| {
                    o.strip_prefix("candLimit=")
                        .and_then(|v| v.parse::<i32>().ok())
                        .is_some_and(|n| n >= 128)
                }) =>
            {
                errors.push(format!(
                    "manifest entry {} (role=rare_recall) missing required candLimit>=128",
                    e.name
                ));
            }
            "interactive" if !opts.contains(&"interactive=1") => {
                errors.push(format!(
                    "manifest entry {} (role=interactive) missing required extraOpts interactive=1",
                    e.name
                ));
            }
            "slips" if e.touch != 0 => {
                errors.push(format!(
                    "manifest entry {} (role=slips) must set touch=0",
                    e.name
                ));
            }
            _ => {}
        }
    }
    errors
}

pub fn audit_set_rows(
    file_label: &str,
    role: &str,
    rows: &[Vec<&str>],
    dict: &ZhDictMeta,
) -> Vec<String> {
    let mut errors = Vec::new();
    let cr = &dict.char_reads;
    let all_words = &dict.all_words;

    let is_clean_exact = matches!(
        role,
        "chat"
            | "spoken"
            | "sent"
            | "long"
            | "compounds"
            | "exact_protect"
            | "three_syl"
            | "fuzzy_on_exact"
            | "ctx_long"
            | "multiturn"
            | "touch_exact"
            | "rare_recall"
    );

    if is_clean_exact {
        let check_empty_dup = matches!(role, "touch_exact");
        let mut seen_empty: HashMap<&str, (usize, &str)> = HashMap::new();
        for (idx, r) in rows.iter().enumerate() {
            if r.len() < 3 {
                errors.push(format!("{}:{} fewer than 3 columns", file_label, idx + 1));
                continue;
            }
            let (ctx, keys, tgt) = (r[0], r[1], r[2]);
            if !keys.is_empty() {
                if !can_spell_exact(tgt, keys, cr) {
                    errors.push(format!(
                        "{}:{} non-exact/typo reading {} for {}",
                        file_label,
                        idx + 1,
                        py_repr(keys),
                        py_repr(tgt)
                    ));
                } else if !word_matches_dict_reading(tgt, keys, dict) {
                    errors.push(format!(
                        "{}:{} wrong word-level polyphone reading {} for {} (not in zh.dict word readings)",
                        file_label,
                        idx + 1,
                        py_repr(keys),
                        py_repr(tgt)
                    ));
                }
            }
            if check_empty_dup && ctx.is_empty() && !keys.is_empty() {
                if let Some(&(prev_ln, prev_tgt)) = seen_empty.get(keys) {
                    if prev_tgt != tgt {
                        errors.push(format!(
                            "{}:{} duplicate empty-context key {} ({} vs line {} {})",
                            file_label,
                            idx + 1,
                            py_repr(keys),
                            py_repr(tgt),
                            prev_ln,
                            py_repr(prev_tgt)
                        ));
                    }
                } else {
                    seen_empty.insert(keys, (idx + 1, tgt));
                }
            }
            for &pat in BANNED_STUTTERS_AND_FRAGS {
                if tgt.contains(pat) || ctx.contains(pat) {
                    errors.push(format!(
                        "{}:{} corrupt stutter/variant {} in target/context",
                        file_label,
                        idx + 1,
                        py_repr(pat)
                    ));
                }
            }
        }
    }

    if role == "exact_protect" {
        let mut seen_empty: HashMap<&str, (usize, &str)> = HashMap::new();
        for (idx, r) in rows.iter().enumerate() {
            if r.len() < 4 {
                errors.push(format!(
                    "{}:{} exact_protect missing no_hijack column",
                    file_label,
                    idx + 1
                ));
                continue;
            }
            let (ctx, keys, tgt, note) = (r[0], r[1], r[2], r[3]);
            if ctx.is_empty() {
                if let Some(&(prev_ln, prev_tgt)) = seen_empty.get(keys) {
                    if prev_tgt != tgt {
                        errors.push(format!(
                            "{}:{} duplicate empty-context key {} ({} vs line {} {})",
                            file_label,
                            idx + 1,
                            py_repr(keys),
                            py_repr(tgt),
                            prev_ln,
                            py_repr(prev_tgt)
                        ));
                    }
                } else {
                    seen_empty.insert(keys, (idx + 1, tgt));
                }
            }
            let Some(rest) = note.strip_prefix("no_hijack=") else {
                errors.push(format!(
                    "{}:{} missing no_hijack= prefix in {}",
                    file_label,
                    idx + 1,
                    py_repr(note)
                ));
                continue;
            };
            let decoys: Vec<&str> = rest.split(',').filter(|s| !s.is_empty()).collect();
            if decoys.is_empty() {
                errors.push(format!("{}:{} empty no_hijack list", file_label, idx + 1));
            }
            for decoy in decoys {
                if !all_words.contains(decoy) {
                    errors.push(format!(
                        "{}:{} non-dict decoy {} for {}->{}",
                        file_label,
                        idx + 1,
                        py_repr(decoy),
                        py_repr(keys),
                        py_repr(tgt)
                    ));
                }
                if can_spell_exact(decoy, keys, cr) {
                    errors.push(format!(
                        "{}:{} exact-homophone decoy {} for {}->{}",
                        file_label,
                        idx + 1,
                        py_repr(decoy),
                        py_repr(keys),
                        py_repr(tgt)
                    ));
                }
            }
        }
    }

    if matches!(
        role,
        "typo" | "touch_slips" | "multi_slip" | "slips" | "slip_archetypes"
    ) {
        for (idx, r) in rows.iter().enumerate() {
            if r.len() < 3 {
                errors.push(format!("{}:{} fewer than 3 columns", file_label, idx + 1));
                continue;
            }
            let (keys, tgt) = (r[1], r[2]);
            let note = r.get(3).copied().unwrap_or("");
            if can_spell_exact(tgt, keys, cr) {
                errors.push(format!(
                    "{}:{} self-exact leak in typo set: {} -> {}",
                    file_label,
                    idx + 1,
                    py_repr(keys),
                    py_repr(tgt)
                ));
            } else {
                let check_fuzzy_leak = matches!(role, "typo" | "touch_slips" | "multi_slip")
                    || (role == "slip_archetypes" && note != "nasal_g");
                if check_fuzzy_leak && can_spell_fuzzy(tgt, keys, cr) {
                    errors.push(format!(
                        "{}:{} disabled-fuzzy leak in typo set: {} -> {}",
                        file_label,
                        idx + 1,
                        py_repr(keys),
                        py_repr(tgt)
                    ));
                }
            }
            if role == "touch_slips" {
                if let Err(e) = validate_taps_note(keys, note) {
                    errors.push(format!("{}:{} {}", file_label, idx + 1, e));
                }
            }
        }
    }

    if role == "partial" {
        for (idx, r) in rows.iter().enumerate() {
            if r.len() < 3 {
                continue;
            }
            let tgt = r[2];
            if matches!(tgt, "地夫" | "得盖") {
                errors.push(format!(
                    "{}:{} broken jieba fragment {}",
                    file_label,
                    idx + 1,
                    py_repr(tgt)
                ));
            }
        }
    }

    if role == "mixed_abbr" {
        let mut seen_empty: HashMap<&str, (usize, &str)> = HashMap::new();
        for (idx, r) in rows.iter().enumerate() {
            if r.len() < 4 {
                errors.push(format!("{}:{} missing kind note", file_label, idx + 1));
                continue;
            }
            let (ctx, keys, tgt, note) = (r[0], r[1], r[2], r[3]);
            if ctx.is_empty() && !keys.is_empty() {
                if let Some(&(prev_ln, prev_tgt)) = seen_empty.get(keys) {
                    if prev_tgt != tgt {
                        errors.push(format!(
                            "{}:{} duplicate empty-context key {} ({} vs line {} {})",
                            file_label,
                            idx + 1,
                            py_repr(keys),
                            py_repr(tgt),
                            prev_ln,
                            py_repr(prev_tgt)
                        ));
                    }
                } else {
                    seen_empty.insert(keys, (idx + 1, tgt));
                }
            }
            if note.contains("kind=apostrophe") {
                if !keys.contains('\'') {
                    errors.push(format!(
                        "{}:{} apostrophe row missing quote: {}",
                        file_label,
                        idx + 1,
                        py_repr(keys)
                    ));
                }
                let stripped = keys.replace('\'', "");
                if !can_spell_exact(tgt, &stripped, cr) {
                    errors.push(format!(
                        "{}:{} invalid apostrophe spelling {} for {}",
                        file_label,
                        idx + 1,
                        py_repr(keys),
                        py_repr(tgt)
                    ));
                } else if !word_matches_dict_reading(tgt, &stripped, dict) {
                    errors.push(format!(
                        "{}:{} wrong word-level polyphone reading {} for {} (not in zh.dict word readings)",
                        file_label,
                        idx + 1,
                        py_repr(keys),
                        py_repr(tgt)
                    ));
                }
            } else if note.contains("kind=mixed_abbr") && !can_spell_mixed_abbr(tgt, keys, cr) {
                errors.push(format!(
                    "{}:{} invalid mixed_abbr {} for {}",
                    file_label,
                    idx + 1,
                    py_repr(keys),
                    py_repr(tgt)
                ));
            }
        }
    }

    if role == "interactive" {
        for (idx, r) in rows.iter().enumerate() {
            if r.len() < 4 {
                errors.push(format!(
                    "{}:{} interactive row missing note",
                    file_label,
                    idx + 1
                ));
                continue;
            }
            let script = r[1];
            let cmds: Vec<&str> = script.split(';').filter(|s| !s.is_empty()).collect();
            if cmds.is_empty() {
                errors.push(format!(
                    "{}:{} empty interactive script",
                    file_label,
                    idx + 1
                ));
            }
            for cmd in cmds {
                let valid = cmd == "space"
                    || cmd == "forget"
                    || cmd.starts_with("type:")
                    || cmd.starts_with("pick:")
                    || cmd.starts_with("pick_text:")
                    || cmd.starts_with("bs:")
                    || cmd.starts_with("learn:")
                    || cmd == "trad:1"
                    || cmd == "trad:0";
                if !valid {
                    errors.push(format!(
                        "{}:{} unknown interactive cmd {}",
                        file_label,
                        idx + 1,
                        py_repr(cmd)
                    ));
                }
            }
        }
    }

    errors
}

pub fn run_audit_sets(dev_dir_arg: Option<&Path>) -> Result<(String, i32), String> {
    let (check_out, check_code) = run_check_sets(dev_dir_arg)?;
    let repo = find_repo_root();
    let here = repo.join("android/test/chinese-lm");
    let sets = here.join("sets");
    let zh_dict = repo.join("data/chinese/zh.dict");
    let manifest_path = sets.join("manifest.tsv");
    let dev_default = here.join("dev");
    let dev_dir = dev_dir_arg.unwrap_or(&dev_default);

    let dict = load_zh_dict_meta(&zh_dict)
        .ok_or_else(|| format!("zh-audit-sets requires valid {}", zh_dict.display()))?;
    let (manifest, _) = load_manifest(&manifest_path);

    let mut errors: Vec<String> = Vec::new();
    errors.extend(audit_manifest_entries(&manifest));
    if check_code != 0 {
        for line in check_out.lines() {
            if let Some(rest) = line.strip_prefix("FAIL ") {
                errors.push(rest.to_owned());
            }
        }
    }

    let mut seen_files: HashSet<String> = HashSet::new();
    let mut total_items = 0usize;
    for entry in &manifest {
        if !seen_files.insert(entry.file.clone()) {
            continue;
        }
        let f = sets.join(&entry.file);
        if !f.is_file() {
            continue;
        }
        let text = fs::read_to_string(&f).map_err(|e| format!("{}: {}", f.display(), e))?;
        let rows: Vec<Vec<&str>> = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.split('\t').collect())
            .collect();
        total_items += rows.len();
        if entry.role == "exact_protect" && rows.len() < 100 {
            errors.push(format!(
                "{} has only {} items (expected >= 100)",
                entry.file,
                rows.len()
            ));
        }
        errors.extend(audit_set_rows(&entry.file, &entry.role, &rows, &dict));

        // Also audit dev mirror for exact-protect to ensure zero bad decoys there too.
        if entry.role == "exact_protect" {
            let df = dev_dir.join(format!("dev-{}", entry.file));
            if df.is_file() {
                let dtext =
                    fs::read_to_string(&df).map_err(|e| format!("{}: {}", df.display(), e))?;
                let drows: Vec<Vec<&str>> = dtext
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| l.split('\t').collect())
                    .collect();
                errors.extend(audit_set_rows(
                    &format!("dev-{}", entry.file),
                    &entry.role,
                    &drows,
                    &dict,
                ));
            }
        }
    }

    let mut out = String::new();
    if !errors.is_empty() {
        for e in errors.iter().take(50) {
            let _ = writeln!(out, "FAIL {}", e);
        }
        let _ = writeln!(out, "Total audit errors: {}", errors.len());
        return Ok((out, 1));
    }
    let _ = writeln!(
        out,
        "PASS zh-audit-sets: {} manifest entries ({} files, {} items) audited cleanly with 0 errors",
        manifest.len(),
        seen_files.len(),
        total_items
    );
    Ok((out, 0))
}

// ---------------------------------------------------------------------------
// make_slips (android/test/chinese-lm/make_slips.py)
// ---------------------------------------------------------------------------

const PHRASES: &str = "
越来越小 yue lai yue xiao
越来越好 yue lai yue hao
越来越多 yue lai yue duo
越来越难 yue lai yue nan
越快越好 yue kuai yue hao
越早越好 yue zao yue hao
越想越气 yue xiang yue qi
一看就懂 yi kan jiu dong
一学就会 yi xue jiu hui
一说就明白 yi shuo jiu ming bai
一想就知道 yi xiang jiu zhi dao
又快又好 you kuai you hao
边走边说 bian zou bian shuo
一心一意 yi xin yi yi
乱七八糟 luan qi ba zao
莫名其妙 mo ming qi miao
自言自语 zi yan zi yu
不知不觉 bu zhi bu jue
实事求是 shi shi qiu shi
半途而废 ban tu er fei
胡说八道 hu shuo ba dao
理所当然 li suo dang ran
一模一样 yi mu yi yang
想方设法 xiang fang she fa
迫不及待 po bu ji dai
小心翼翼 xiao xin yi yi
无可奈何 wu ke nai he
心不在焉 xin bu zai yan
我们一起去 wo men yi qi qu
你在干什么 ni zai gan shen me
没关系 mei guan xi
怎么办 zen me ban
我觉得 wo jue de
明天见 ming tian jian
不好意思 bu hao yi si
我知道了 wo zhi dao le
现在几点了 xian zai ji dian le
已经 yi jing
喜欢 xi huan
学校 xue xiao
朋友 peng you
时间 shi jian
问题 wen ti
工作 gong zuo
应该 ying gai
准备 zhun bei
漂亮 piao liang
简单 jian dan
";

const DEV_PHRASES: &str = "
越来越近 yue lai yue jin
越来越冷 yue lai yue leng
越多越好 yue duo yue hao
越说越乱 yue shuo yue luan
越看越喜欢 yue kan yue xi huan
一听就懂 yi ting jiu dong
一看就知道 yi kan jiu zhi dao
一用就坏 yi yong jiu huai
又便宜又好 you pian yi you hao
一边吃一边说 yi bian chi yi bian shuo
七上八下 qi shang ba xia
一路平安 yi lu ping an
津津有味 jin jin you wei
恍然大悟 huang ran da wu
不可思议 bu ke si yi
马马虎虎 ma ma hu hu
一言为定 yi yan wei ding
半信半疑 ban xin ban yi
千方百计 qian fang bai ji
自由自在 zi you zi zai
无所谓 wu suo wei
来不及 lai bu ji
差不多 cha bu duo
没问题 mei wen ti
谢谢你 xie xie ni
对不起 dui bu qi
你说什么 ni shuo shen me
我们走吧 wo men zou ba
明天再说 ming tian zai shuo
你吃饭了吗 ni chi fan le ma
我马上到 wo ma shang dao
等一下 deng yi xia
真的吗 zhen de ma
太好了 tai hao le
电话 dian hua
东西 dong xi
地方 di fang
衣服 yi fu
医院 yi yuan
周末 zhou mo
晚上 wan shang
开心 kai xin
";

const REPORTED: &[(&str, &str, &str)] = &[("yuelaiyuxiao", "越来越小", "reported")];

const EXACT_WORD_COLLISIONS: &[(&str, &str)] = &[
    ("yijin", "已经"),
    ("xihua", "喜欢"),
    ("sijian", "时间"),
    ("meguanxi", "没关系"),
];

fn ansi_keys() -> Vec<(char, f64, f64)> {
    const ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
    const OFFSETS: [f64; 3] = [0.0, 0.25, 0.75];
    let mut out = Vec::with_capacity(26);
    for (r, row) in ROWS.iter().enumerate() {
        for (i, k) in row.chars().enumerate() {
            out.push((k, i as f64 + OFFSETS[r], r as f64));
        }
    }
    out
}

fn neighbours(ansi: &[(char, f64, f64)], k: char) -> Vec<char> {
    let (_, x, y) = ansi.iter().copied().find(|&(c, _, _)| c == k).unwrap();
    ansi.iter()
        .copied()
        .filter(|&(j, a, b)| j != k && (a - x).powi(2) + (b - y).powi(2) <= 1.25 * 1.25)
        .map(|(j, _, _)| j)
        .collect()
}

fn make_slip(rng: &mut PyRandom, ansi: &[(char, f64, f64)], keys: &str, kind: &str) -> String {
    let b = keys.as_bytes();
    let i = rng.randrange(b.len());
    if kind == "drop" {
        return format!("{}{}", &keys[..i], &keys[i + 1..]);
    }
    if kind == "double" {
        return format!("{}{}{}", &keys[..i], keys.as_bytes()[i] as char, &keys[i..]);
    }
    if kind == "near" {
        let nb = neighbours(ansi, b[i] as char);
        let picked = *rng.choice(&nb);
        return format!("{}{}{}", &keys[..i], picked, &keys[i + 1..]);
    }
    let positions: Vec<usize> = (0..b.len() - 1).filter(|&p| b[p] != b[p + 1]).collect();
    let j = *rng.choice(&positions);
    format!(
        "{}{}{}{}",
        &keys[..j],
        b[j + 1] as char,
        b[j] as char,
        &keys[j + 2..]
    )
}

pub fn run_make_slips(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("usage: zh-make-slips SETS_DIR [HARNESS_SETS_DIR] | --dev DEV_DIR".to_owned());
    }
    let dev = args[0] == "--dev";
    let ansi = ansi_keys();
    let mut rng = PyRandom::seed_u32(if dev { 4780 } else { 478 });
    let mut out: Vec<(String, String, String)> = if dev {
        Vec::new()
    } else {
        REPORTED
            .iter()
            .map(|&(a, b, c)| (a.to_owned(), b.to_owned(), c.to_owned()))
            .collect()
    };

    let src = if dev { DEV_PHRASES } else { PHRASES };
    for line in src.trim().split('\n') {
        let mut parts = line.split_whitespace();
        let Some(text) = parts.next() else {
            continue;
        };
        let keys: String = parts.collect();
        for kind in ["drop", "double", "swap", "near"] {
            let s = make_slip(&mut rng, &ansi, &keys, kind);
            if !dev && EXACT_WORD_COLLISIONS.contains(&(s.as_str(), text)) {
                continue;
            }
            out.push((s, text.to_owned(), kind.to_owned()));
        }
    }

    if dev {
        let dev_dir = args
            .get(1)
            .ok_or_else(|| "zh-make-slips --dev requires DEV_DIR".to_owned())?;
        let path = Path::new(dev_dir).join("dev-slips-pc.tsv");
        let mut buf = String::new();
        for (k, t, kind) in &out {
            let _ = writeln!(buf, "\t{}\t{}\t{}", k, t, kind);
        }
        fs::write(&path, buf).map_err(|e| format!("{}: {}", path.display(), e))?;
        return Ok(());
    }

    let sets_dir = Path::new(&args[0]);
    let mut buf = String::new();
    for (k, t, kind) in &out {
        let _ = writeln!(buf, "{}\t{}\t{}", k, t, kind);
    }
    let out1 = sets_dir.join("slips-pc.tsv");
    fs::write(&out1, &buf).map_err(|e| format!("{}: {}", out1.display(), e))?;

    if let Some(hdir) = args.get(1) {
        let mut hbuf = String::new();
        for (k, t, kind) in &out {
            let _ = writeln!(hbuf, "\t{}\t{}\t{}", k, t, kind);
        }
        let out2 = Path::new(hdir).join("slips-pc.tsv");
        fs::write(&out2, hbuf).map_err(|e| format!("{}: {}", out2.display(), e))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// tune_fix (android/test/chinese-lm/tune_fix.py)
// ---------------------------------------------------------------------------

const FIX_PAGE: i64 = 5;
const FIX_W: f64 = 0.5;

fn resolve_dev_set_file(sets_dir: &Path, name: &str) -> PathBuf {
    let direct = sets_dir.join(format!("dev-{}.tsv", name));
    if direct.exists() {
        return direct;
    }
    let manifest_path = find_repo_root().join("android/test/chinese-lm/sets/manifest.tsv");
    let (_, by_name) = load_manifest(&manifest_path);
    if let Some(entry) = by_name.get(name) {
        let mapped = sets_dir.join(format!("dev-{}", entry.file));
        if mapped.exists() {
            return mapped;
        }
    }
    direct
}

struct TuneFixItem {
    target: String,
    rank: i64,
    first: Option<f64>,
    fix: Option<(f64, String)>,
    order: Vec<String>,
}

fn load_tune_fix(out_dir: &Path, sets_dir: &Path, name: &str) -> Result<Vec<TuneFixItem>, String> {
    let set_file = resolve_dev_set_file(sets_dir, name);
    let items: Vec<Vec<String>> = fs::read_to_string(&set_file)
        .map_err(|e| format!("{}: {}", set_file.display(), e))?
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split('\t').map(ToOwned::to_owned).collect())
        .collect();
    let rows_file = out_dir.join(format!("model.dev-{}.tsv", name));
    let rows: Vec<Vec<String>> = fs::read_to_string(&rows_file)
        .map_err(|e| format!("{}: {}", rows_file.display(), e))?
        .lines()
        .map(|l| l.split('\t').map(ToOwned::to_owned).collect())
        .collect();
    let dump_file = out_dir.join(format!("model.dev-{}.tsv.dump", name));
    let mut dump: HashMap<usize, Vec<(i64, f64, String)>> = HashMap::new();
    for l in fs::read_to_string(&dump_file)
        .map_err(|e| format!("{}: {}", dump_file.display(), e))?
        .lines()
    {
        let parts: Vec<&str> = l.split('\t').collect();
        if parts.len() >= 4 {
            let i: usize = parts[0].parse().unwrap_or(0);
            let r: i64 = parts[1].parse().unwrap_or(0);
            let lp: f64 = parts[2].parse().unwrap_or(0.0);
            dump.entry(i)
                .or_default()
                .push((r, lp, parts[3].to_owned()));
        }
    }

    let mut res = Vec::new();
    for (i, (it, row)) in items.iter().zip(&rows).enumerate() {
        let target = it[2].clone();
        let mut lit: Vec<(f64, String)> = Vec::new();
        let mut fixes: Vec<(f64, String)> = Vec::new();
        if let Some(entries) = dump.get(&i) {
            for (r, lp, text) in entries {
                if *r == -2 {
                    if fixes.is_empty() {
                        fixes.push((*lp - FIX_W * 4.0_f64.ln_1p(), text.clone()));
                    }
                } else if !lit.iter().any(|(_, t)| t == text) {
                    let eff_r = if *r < 0 { 4.0 } else { *r as f64 };
                    lit.push((*lp - FIX_W * eff_r.ln_1p(), text.clone()));
                }
            }
        }
        // Python `lit.sort(key=lambda x: -x[0])` is a stable sort descending by score.
        lit.sort_by(|a, b| b.0.total_cmp(&a.0));
        let order: Vec<String> = lit.iter().map(|(_, t)| t.clone()).collect();
        let mut rank = match order.iter().position(|t| t == &target) {
            Some(pos) => pos as i64,
            None => row[0].parse::<i64>().unwrap_or(-1),
        };
        if rank >= 0 && !order.contains(&target) {
            rank = rank.max(order.len() as i64);
        }
        res.push(TuneFixItem {
            target,
            rank,
            first: lit.first().map(|(s, _)| *s),
            fix: fixes.into_iter().next(),
            order,
        });
    }
    Ok(res)
}

fn ranked_item(it: &TuneFixItem, margin: f64, floor: f64) -> i64 {
    let (Some(first), Some((lp, text))) = (it.first, it.fix.as_ref()) else {
        return it.rank;
    };
    if it.order.first().is_some_and(|o0| o0 == text) {
        return it.rank;
    }
    let at = if *lp > first + margin {
        0
    } else if *lp > first - floor {
        FIX_PAGE - 1
    } else {
        return it.rank;
    };
    if let Some(pos) = it.order.iter().position(|o| o == text) {
        if (pos as i64) <= at {
            return it.rank;
        }
    }
    if text == &it.target {
        return at;
    }
    if it.rank < 0 {
        return it.rank;
    }
    let moved = it
        .order
        .iter()
        .position(|o| o == text)
        .is_some_and(|pos| (pos as i64) < it.rank);
    if at <= it.rank {
        it.rank + if moved { 0 } else { 1 }
    } else {
        it.rank
    }
}

fn score_tune_fix(
    data: &BTreeMap<String, Vec<TuneFixItem>>,
    margin: f64,
    floor: f64,
) -> BTreeMap<String, (f64, f64)> {
    let mut res = BTreeMap::new();
    for (name, items) in data {
        let n = items.len();
        let mut r0 = 0usize;
        let mut rp = 0usize;
        for it in items {
            let r = ranked_item(it, margin, floor);
            if r == 0 {
                r0 += 1;
            }
            if (0..FIX_PAGE).contains(&r) {
                rp += 1;
            }
        }
        res.insert(
            name.clone(),
            (100.0 * r0 as f64 / n as f64, 100.0 * rp as f64 / n as f64),
        );
    }
    res
}

pub fn run_tune_fix(args: &[String]) -> Result<String, String> {
    if args.len() < 2 {
        return Err("usage: zh-tune-fix OUT_DIR SETS_DIR [MARGIN FLOOR]".to_owned());
    }
    let out_dir = Path::new(&args[0]);
    let sets_dir = Path::new(&args[1]);
    let mut names = Vec::new();
    if let Ok(rd) = fs::read_dir(out_dir) {
        for entry in rd.flatten() {
            if let Some(fname) = entry.file_name().to_str() {
                if let Some(rest) = fname
                    .strip_prefix("model.dev-")
                    .and_then(|s| s.strip_suffix(".tsv"))
                {
                    names.push(rest.to_owned());
                }
            }
        }
    }
    names.sort();
    let mut data = BTreeMap::new();
    for n in &names {
        data.insert(n.clone(), load_tune_fix(out_dir, sets_dir, n)?);
    }
    let base = score_tune_fix(&data, f64::INFINITY, f64::NEG_INFINITY);
    let mut out = String::new();
    if args.len() >= 4 {
        let margin: f64 = args[2].parse().map_err(|e| format!("margin: {e}"))?;
        let floor: f64 = args[3].parse().map_err(|e| format!("floor: {e}"))?;
        let new = score_tune_fix(&data, margin, floor);
        for n in &names {
            let _ = writeln!(
                out,
                "{}: {:.1} / {:.1} -> {:.1} / {:.1}",
                n, base[n].0, base[n].1, new[n].0, new[n].1
            );
        }
        return Ok(out);
    }
    let _ = writeln!(out, "margin floor | {}", names.join(" | "));
    let base_cells = names
        .iter()
        .map(|n| format!("{:.1}/{:.1}", base[n].0, base[n].1))
        .collect::<Vec<_>>()
        .join(" | ");
    let _ = writeln!(out, "base | {}", base_cells);
    for (mlabel, margin) in [
        ("1", 1.0),
        ("0", 0.0),
        ("-0.25", -0.25),
        ("-0.5", -0.5),
        ("-0.75", -0.75),
        ("-1", -1.0),
        ("-1.5", -1.5),
        ("-2", -2.0),
        ("-3", -3.0),
    ] {
        for (flabel, floor) in [
            ("-inf", f64::NEG_INFINITY),
            ("2", 2.0),
            ("3", 3.0),
            ("4", 4.0),
            ("5", 5.0),
        ] {
            let r = score_tune_fix(&data, margin, floor);
            let cells = names
                .iter()
                .map(|n| format!("{:.1}/{:.1}", r[n].0, r[n].1))
                .collect::<Vec<_>>()
                .join(" | ");
            let _ = writeln!(out, "{} {} | {}", mlabel, flabel, cells);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sebtype-zh-tools-{}-{}-{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn check_sets_validates_repo_manifest() {
        let (out, code) = run_check_sets(None).unwrap();
        assert_eq!(code, 0, "check_sets failed:\n{}", out);
        assert!(out.starts_with("PASS check_sets:"));
    }

    #[test]
    fn audit_sets_validates_all_committed_sets() {
        let (out, code) = run_audit_sets(None).unwrap();
        assert_eq!(code, 0, "zh-audit-sets failed:\n{}", out);
        assert!(out.starts_with("PASS zh-audit-sets:"));
    }

    #[test]
    fn audit_set_rows_catches_corrupt_items() {
        let zh_dict = find_repo_root().join("data/chinese/zh.dict");
        let Some(dict) = load_zh_dict_meta(&zh_dict) else {
            return;
        };
        // 1. Typo in clean exact set
        let clean_errs = audit_set_rows(
            "sent-chat.tsv",
            "sent",
            &[vec!["", "saunxiang", "蒜香", "蒜 香"]],
            &dict,
        );
        assert!(
            clean_errs.iter().any(|e| e.contains("non-exact/typo")),
            "expected clean-set typo error, got {:?}",
            clean_errs
        );
        // 2. Self-exact and disabled-fuzzy leaks in typo set
        let typo_errs = audit_set_rows(
            "typo.tsv",
            "typo",
            &[
                vec!["", "laibimianganmo", "来避免感冒", "omit"],
                vec!["", "yanjiuyinyu", "研究英语", "omit"],
            ],
            &dict,
        );
        assert!(
            typo_errs.iter().any(|e| e.contains("self-exact leak")),
            "expected self-exact leak, got {:?}",
            typo_errs
        );
        assert!(
            typo_errs.iter().any(|e| e.contains("disabled-fuzzy leak")),
            "expected disabled-fuzzy leak, got {:?}",
            typo_errs
        );
        // 3. Exact-homophone decoy, non-dict decoy, and duplicate empty-context conflict in exact-protect
        let ep_errs = audit_set_rows(
            "exact-protect.tsv",
            "exact_protect",
            &[
                vec!["", "changan", "长安", "no_hijack=长安南"],
                vec!["", "changan", "长按", "no_hijack=长暗"],
                vec!["", "gongshi", "公式", "no_hijack=攻势"],
            ],
            &dict,
        );
        assert!(
            ep_errs
                .iter()
                .any(|e| e.contains("duplicate empty-context")),
            "expected duplicate empty-context conflict, got {:?}",
            ep_errs
        );
        assert!(
            ep_errs.iter().any(|e| e.contains("non-dict decoy")),
            "expected non-dict decoy error, got {:?}",
            ep_errs
        );
        assert!(
            ep_errs.iter().any(|e| e.contains("exact-homophone decoy")),
            "expected exact-homophone decoy error, got {:?}",
            ep_errs
        );
        // 4. Word-level polyphone mismatch (per-char valid in zh.dict, but wrong for the word!)
        let poly_ep = audit_set_rows(
            "exact-protect.tsv",
            "exact_protect",
            &[vec!["", "kaifei", "岂非", "no_hijack=咖啡"]],
            &dict,
        );
        assert!(
            poly_ep
                .iter()
                .any(|e| e.contains("wrong word-level polyphone reading")),
            "expected word-level polyphone mismatch for kaifei->岂非, got {:?}",
            poly_ep
        );
        let poly_apos = audit_set_rows(
            "mixed-abbr-apostrophe.tsv",
            "mixed_abbr",
            &[
                vec!["", "ke'e", "可恶", "kind=apostrophe"],
                vec!["", "yan'an", "延安", "kind=apostrophe"],
                vec!["", "yan'an", "沿岸", "kind=apostrophe"],
            ],
            &dict,
        );
        assert!(
            poly_apos
                .iter()
                .any(|e| e.contains("wrong word-level polyphone reading")),
            "expected word-level polyphone mismatch for ke'e->可恶, got {:?}",
            poly_apos
        );
        assert!(
            poly_apos
                .iter()
                .any(|e| e.contains("duplicate empty-context")),
            "expected duplicate empty-context conflict for yan'an, got {:?}",
            poly_apos
        );
    }

    #[test]
    fn audit_manifest_rejects_empty_and_missing_role_opts() {
        let empty_errs = audit_manifest_entries(&[]);
        assert!(
            empty_errs.iter().any(|e| e.contains("0 entries")),
            "expected empty manifest error, got {:?}",
            empty_errs
        );
        let bad_entry = ManifestEntry {
            name: "touch-spatial-slips".to_owned(),
            file: "touch-spatial-slips.tsv".to_owned(),
            tier: 4,
            role: "touch_slips".to_owned(),
            fuzzy_mask: 0,
            touch: 1,
            nine_key: 0,
            session: 0,
            bar_tol: 2.0,
            extra_opts: String::new(),
        };
        let opt_errs = audit_manifest_entries(&[bad_entry]);
        assert!(
            opt_errs.iter().any(|e| e.contains("phoneTouch=1")),
            "expected missing phoneTouch=1 error, got {:?}",
            opt_errs
        );
    }

    #[test]
    fn make_slips_matches_committed_set() {
        let d = temp_dir("slips");
        let h = d.join("harness");
        fs::create_dir_all(&h).unwrap();
        run_make_slips(&[
            d.to_string_lossy().into_owned(),
            h.to_string_lossy().into_owned(),
        ])
        .unwrap();
        let committed = find_repo_root().join("android/test/chinese-lm/sets/slips-pc.tsv");
        if committed.is_file() {
            assert_eq!(
                fs::read_to_string(&committed)
                    .unwrap()
                    .replace("\r\n", "\n"),
                fs::read_to_string(h.join("slips-pc.tsv")).unwrap()
            );
        }
        run_make_slips(&["--dev".to_owned(), d.to_string_lossy().into_owned()]).unwrap();
        let dev_slips = fs::read_to_string(d.join("dev-slips-pc.tsv")).unwrap();
        assert_eq!(dev_slips.lines().count(), 42 * 4);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn tune_fix_sweep_and_explicit() {
        let d = temp_dir("tunefix");
        let out_d = d.join("out");
        let sets_d = d.join("sets");
        fs::create_dir_all(&out_d).unwrap();
        fs::create_dir_all(&sets_d).unwrap();
        fs::write(
            sets_d.join("dev-slips-pc.tsv"),
            "\tyuelaiyuxiao\t越来越小\treported\n\tnihao\t你好\tdrop\n",
        )
        .unwrap();
        fs::write(
            out_d.join("model.dev-slips-pc.tsv"),
            "1\tyuelaiyuxiao\t越来越小\t越来越笑|越来越小\n0\tnihao\t你好\t你好\n",
        )
        .unwrap();
        fs::write(
            out_d.join("model.dev-slips-pc.tsv.dump"),
            "0\t0\t-3.5\t越来越笑\n0\t1\t-4.0\t越来越小\n0\t-2\t-2.1\t越来越小\n1\t0\t-1.0\t你好\n",
        )
        .unwrap();
        let explicit = run_tune_fix(&[
            out_d.to_string_lossy().into_owned(),
            sets_d.to_string_lossy().into_owned(),
            "-0.5".to_owned(),
            "3".to_owned(),
        ])
        .unwrap();
        assert_eq!(explicit, "slips-pc: 50.0 / 100.0 -> 100.0 / 100.0\n");
        let sweep = run_tune_fix(&[
            out_d.to_string_lossy().into_owned(),
            sets_d.to_string_lossy().into_owned(),
        ])
        .unwrap();
        assert!(sweep.starts_with("margin floor | slips-pc\nbase | 50.0/100.0\n"));
        let _ = fs::remove_dir_all(&d);
    }
}
