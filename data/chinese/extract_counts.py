#!/usr/bin/env python3
# SebType Chinese corpus unigram/bigram extractor & lexical discoverer for zh.dict (#564, #779). Apache-2.0, SebType.
"""Extract leakage-checked train-split unigram/bigram counts and discover modern Chinese words.

Reads train-split *.txt files produced by tools/chinese-lm/corpus.py (excluding *.dev.txt),
verifies zero overlap against android/test/chinese-lm/sets/ (and any --dev-dir) via
tools/chinese-lm/overlap.py, optionally discovers zero-GPL modern vocabulary from:

  1. Train-split Wikipedia 20231101.zh article titles (CC BY-SA 4.0, OpenCC t2s, corpus-attested)
  2. Deterministic PMI + left/right branching-entropy compound discovery over the train corpus
     (strictly filtering function-word boundaries to avoid syntactic-bigram pollution, #564)

Then loads the full candidate lexicon (jieba ∪ CC-CEDICT ∪ THUOCL ∪ reading_overrides ∪ discovered)
into jieba BEFORE counting unigrams and bigrams (HMM=False), so THUOCL, CC-CEDICT, and discovered
modern words receive true corpus unigram & bigram statistics.

Writes a deterministic 4-column TSV separating true unweighted raw counts from normalized
domain-balanced mixture probabilities:

    U<TAB>word<TAB>raw_count<TAB>mix_prob
    B<TAB>w1<TAB>w2<TAB>raw_count<TAB>mix_prob

Keeping raw_count and mix_prob separate lets `sebtype-data chinese` apply count cutoffs, PMI checks,
and absolute discounting on true raw counts while ranking vocabulary by domain-balanced probability.
"""

from __future__ import annotations

import argparse
import gc
import hashlib
import json
import math
import multiprocessing as mp
import os
import pickle
import re
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]

# Normalized domain weights across non-LCCC train-split corpora (sum = 1.0 over present sources).
# Chat/spoken ~36% (including modest Apache-2.0 synthetic-colloquial share when present),
# news ~20%, encyclopedia/general prose ~44%.
DEFAULT_WEIGHTS: dict[str, float] = {
    "meetings": 0.12,
    "hundredcv": 0.12,
    "tatoeba": 0.04,
    "kdconv": 0.03,
    "oasst2": 0.04,
    "synthetic-colloquial": 0.03,
    "wikinews": 0.20,
    "wikipedia": 0.325,
    "wikibooks": 0.035,
    "wikiquote": 0.028,
    "wikivoyage": 0.027,
    "wikisource": 0.005,
}

EXCLUDED_STEMS: set[str] = set()

# Syntactic function-word boundary filters for PMI/entropy compound discovery.
# Prevents promoting syntactic fragments (我的, 也是, 就会, 的人, 进行了, 不与, etc., #564)
# and number-stripped Wikipedia date/counter fragments (年起, 月至, 个月, 日正式, 等人)
# while preserving true lexical compounds & modern entities (年终奖, 共享单车, 工作日, etc.).
_BAN_BOUNDARY_BOTH = set(
    "的了着过是在和与及或而但却也就都很太更最把被让给向往从对于以为将并且又再还才只仅"
    "吗呢吧啊呀哦嗯啦嘛哈喔哎唉我你他她它咱您这那哪谁不没地得挺蛮"
)
BAN_START_CHARS = _BAN_BOUNDARY_BOTH | set(
    "刚曾均皆乃即若如虽因故则亦其之所者某各每凡别莫勿真"
)
BAN_END_CHARS = _BAN_BOUNDARY_BOTH | set("个些")
BAN_START_TOKENS = set(
    "年月日时分秒起至等该此第约些每各某其本需应须有会能要想由可后前越较说"
)
BAN_START_1PLUS2_TOKENS = set("众回人来去")
BAN_END_TOKENS = set("起至等该此第约个些每各某其需应须有会由时所要到著")
BAN_END_3PLUS_TOKENS = set("前后来的")
MEASURE_START_TOKENS = set(
    "个张部本只条位名件套辆架艘座场次项种款批届期集季级号型线枚家句任"
)
NUMERAL_CHARS = set("一二两三四五六七八九十百千万亿半几多")
CLASSIFIER_CHARS = set(
    "个张部本只条位名台件套辆架艘座场次项种款批届期集季级枚块片颗支根把朵间家户份斤克米岁年天月日"
)
POSITION_WORDS = set("上中下里内")
POS_2CHAR_SECOND = set("有是为所去来到看说做面边头方因")
BAN_INNER_TOKENS = {
    "一个",
    "一种",
    "一些",
    "一样",
    "一直",
    "一般",
    "可以",
    "可能",
    "因为",
    "所以",
    "但是",
    "如果",
    "虽然",
    "已经",
    "还是",
    "或者",
    "而且",
    "以及",
    "关于",
    "通过",
    "进行",
    "作为",
    "成为",
    "没有",
    "不是",
    "不会",
    "不能",
    "不要",
    "不用",
    "就是",
    "也是",
    "都是",
    "只是",
    "则是",
    "便是",
    "仍是",
    "已是",
    "而是",
    "却是",
    "会有",
    "我们",
    "你们",
    "他们",
    "她们",
    "它们",
    "咱们",
    "大家",
    "别人",
    "人家",
    "这个",
    "那个",
    "这些",
    "那些",
    "什么",
    "怎么",
    "这样",
    "那样",
    "自己",
    "其中",
    "之后",
    "之前",
    "以后",
    "以前",
    "时候",
    "开始",
    "位于",
    "首次",
    "正式",
    "成立",
    "启用",
    "允许",
    "截至",
    "目前",
    "当年",
    "次年",
    "同年",
    "此外",
    "另外",
    "同时",
    "随后",
    "此后",
    "此前",
    "期间",
    "之间",
    "以内",
    "以外",
    "以上",
    "以下",
    "左右",
    "前后",
    "大约",
    "共计",
    "共有",
    "拥有",
    "具有",
    "包括",
    "包含",
    "属于",
    "名为",
    "称为",
    "然后",
    "不过",
    "其实",
    "当然",
    "应该",
    "觉得",
    "感觉",
    "知道",
    "认为",
    "希望",
    "想要",
    "需要",
    "必须",
    "有点",
    "比较",
    "非常",
    "特别",
    "真的",
    "确实",
    "肯定",
    "一定",
    "听起来",
    "看起来",
    "说起来",
    "许多",
    "很多",
    "离开",
    "亲自",
    "除了",
    "甚至",
    "通常",
    "实际",
    "任何",
    "全部",
    "所有",
    "部分",
    "主要",
    "正在",
    "曾经",
    "刚刚",
    "刚才",
    "现在",
    "最近",
    "这边",
    "那边",
    "这里",
    "那里",
    "这么",
    "那么",
    "部副",
    "局副",
    "厅副",
    "委副",
    "处副",
    "院副",
}

# Fixed priority order for deterministic deduplication across token splits.
KIND_PRIORITY: dict[str, int] = {
    "pmi_sfx": 4,
    "pmi_bi": 3,
    "pmi_hi": 2,
    "pmi_tri": 1,
    "pmi_quad": 0,
}

# Productive Chinese lexical compound suffixes (must be a 1-char suffix token t1s).
PRODUCTIVE_SUFFIX_CHARS = set(
    "机员站码费柜委器车锅卡群区包馆店厂厅院局网餐菜茶粉面饼饭粥汤酒药病症炎术仪镜灯扇炉箱锁表环笔纸书版号牌证券票税险贷款账薪假班课考题卷分级率度量值力感型式法制化性学论史图谱录集传记歌戏赛屏桩帧猫"
)
# High-precision morphological noun-head suffixes for 2-char content word + 1-char suffix (e.g. 存款机, 高速费).
# Requires positive PMI (>= min_strict_suffix_pmi) + boundary bans + branching-entropy validation.
STRICT_NOUN_SUFFIXES = set("机员站码费柜器锅卡餐馆店厂厅院票税险锁灯仪桩屏")

_PAREN_DISAMBIG_RE = re.compile(r"\s*[\(（][^)）]*[\)）]\s*$")


def _is_taiwan_zhu_variant(w: str, static_zhu_words: frozenset[str]) -> bool:
    """Reject Taiwan 牠 and any discovered 著 word lacking a known static multi-char 著 substring."""
    if "牠" in w:
        return True
    if "著" not in w:
        return False
    return not any(zw in w for zw in static_zhu_words)


def _has_jp_shinjitai(w: str, jp_shinjitai: frozenset[str]) -> bool:
    return bool(jp_shinjitai) and any(ch in jp_shinjitai for ch in w)


def _is_fragment_tokens(
    tokens: tuple[str, ...],
    w: str,
    static_zhu_words: frozenset[str],
    jieba_words: set[str],
    jp_shinjitai: frozenset[str] = frozenset(),
) -> bool:
    """Reject syntactic phrase fragments, measure/numeral phrases, position edges, JP Shinjitai, and Taiwan 著 variants."""
    if not is_common_bmp_han(w):
        return True
    if _has_jp_shinjitai(w, jp_shinjitai):
        return True
    if _is_taiwan_zhu_variant(w, static_zhu_words):
        return True
    if "著" in tokens:
        return True
    if len(tokens) == 2 and len(tokens[0]) >= 2 and tokens[0] == tokens[1]:
        return True
    if w[0] in BAN_START_CHARS or w[-1] in BAN_END_CHARS:
        return True
    t0 = tokens[0]
    tn = tokens[-1]
    if t0 in BAN_START_TOKENS or (len(w) >= 3 and t0 in BAN_START_1PLUS2_TOKENS):
        return True
    if tn in BAN_END_TOKENS or (len(w) >= 3 and tn in BAN_END_3PLUS_TOKENS):
        return True
    for t in tokens:
        if t in BAN_INNER_TOKENS:
            return True
    # Measure/classifier prefix (blocks both 1+1 and 1+2+ non-jieba discoveries like 个网, 家店, 句话, 家公司, 任总统, 部电影, 张专辑, 个国家; preserves 个税 in jieba & 走位)
    if len(t0) == 1 and t0 in MEASURE_START_TOKENS and w not in jieba_words:
        return True
    if t0 == "个" and len(tokens) == 2 and tokens[1] in {"月", "人", "年", "天"}:
        return True
    # Numeral + classifier prefix (blocks 两台机, 万张票, 两个人, 三个月, 一枚银牌, 一人, 三人, 一词, 一书)
    if len(t0) == 2 and t0[0] in NUMERAL_CHARS and t0[1] in CLASSIFIER_CHARS:
        return True
    if (
        len(t0) == 1
        and t0 in NUMERAL_CHARS
        and len(tokens) == 2
        and (
            tokens[1] in CLASSIFIER_CHARS
            or tokens[1] in {"人", "词", "职", "书", "名", "位"}
        )
    ):
        return True
    # Position-word fragments (blocks 情况下, 比赛中, 中遇到, 上有, 中有; preserves 内卷, 上分, 下单)
    if len(tn) == 1 and tn in POSITION_WORDS:
        return True
    if len(t0) == 1 and t0 in POSITION_WORDS:
        if len(w) >= 3 or (len(w) == 2 and tn in POS_2CHAR_SECOND):
            return True
    return False


def is_han_word(w: str) -> bool:
    if not w or len(w) > 8:
        return False
    for ch in w:
        cp = ord(ch)
        if not (
            (0x3400 <= cp <= 0x4DBF)
            or (0x4E00 <= cp <= 0x9FFF)
            or (0x20000 <= cp <= 0x3134F)
        ):
            return False
    return True


def is_common_bmp_han(w: str) -> bool:
    if not w or len(w) > 8:
        return False
    for ch in w:
        cp = ord(ch)
        if not (0x4E00 <= cp <= 0x9FFF):
            return False
    return True


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _shannon_entropy(counts: dict[str, int]) -> float:
    tot = sum(counts.values())
    if tot <= 1:
        return 0.0
    terms = []
    for c in sorted(counts.values()):
        p = c / tot
        terms.append(-p * math.log(p))
    return math.fsum(terms)


def _convert_t2s(
    text: str, ts_ch_trans: dict[int, int], ts_ph: dict[str, str], max_ph_len: int
) -> str:
    """Deterministic OpenCC t2s using pinned TSCharacters.txt + TSPhrases.txt."""
    if not ts_ph:
        return text.translate(ts_ch_trans)
    n = len(text)
    out: list[str] = []
    i = 0
    while i < n:
        matched = False
        for j in range(min(n, i + max_ph_len), i + 1, -1):
            sub = text[i:j]
            rep = ts_ph.get(sub)
            if rep is not None:
                out.append(rep)
                i = j
                matched = True
                break
        if not matched:
            out.append(text[i].translate(ts_ch_trans))
            i += 1
    return "".join(out)


def detect_wiki_parquet_revision(wiki_parquet_dir: Path) -> str | None:
    """Read verified Wikipedia parquet revision from directory metadata, or return None if unverified."""
    for cand in (
        wiki_parquet_dir / "REVISION",
        wiki_parquet_dir / ".revision",
        wiki_parquet_dir.parent / "REVISION",
        wiki_parquet_dir.parent / ".revision",
    ):
        if cand.is_file():
            val = cand.read_text(encoding="utf-8").strip()
            if val:
                return val
    return None


def hash_wiki_parquets(wiki_parquet_dir: Path) -> tuple[str, list[dict]]:
    """Hash the exact sorted *.parquet files read and compute a combined manifest SHA-256."""
    parquets = sorted(wiki_parquet_dir.glob("*.parquet"))
    if not parquets:
        raise FileNotFoundError(f"No *.parquet files found in {wiki_parquet_dir}")
    file_entries: list[dict] = []
    manifest_h = hashlib.sha256()
    for p in parquets:
        sz = p.stat().st_size
        sha = sha256_file(p)
        file_entries.append({"name": p.name, "bytes": sz, "sha256": sha})
        manifest_h.update(f"{p.name}\t{sz}\t{sha}\n".encode())
    return manifest_h.hexdigest(), file_entries


def _run_sebtype_data(*args: str) -> str:
    cargo = shutil.which("cargo")
    if cargo is None:
        home_cargo = Path.home() / ".cargo/bin/cargo"
        if home_cargo.is_file():
            cargo = str(home_cargo)
    if cargo is not None:
        return subprocess.check_output(
            [
                cargo,
                "run",
                "--release",
                "--locked",
                "-q",
                "-p",
                "sebtype-data",
                "--",
                *args,
            ],
            cwd=REPO,
            text=True,
        )
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR", str(REPO / "target")))
    prebuilt = target_dir / "release/sebtype-data"
    if prebuilt.is_file():
        return subprocess.check_output([str(prebuilt), *args], cwd=REPO, text=True)
    raise RuntimeError(
        "cargo missing from PATH (install Rust or add $HOME/.cargo/bin to PATH)"
    )


def load_wiki_train_titles(
    wiki_parquet_dir: Path,
    cache_dir: Path,
    static_zhu_words: frozenset[str],
    jp_shinjitai: frozenset[str] = frozenset(),
) -> set[str]:
    """Extract clean simplified 2-8 Han titles from train-split Wikipedia 20231101.zh parquets."""
    import pyarrow.parquet as pq

    sys.path.insert(0, str(REPO / "tools/chinese-lm"))
    from common import split as corpus_split

    t2s = json.loads(
        _run_sebtype_data("chinese", "dump-opencc-t2s", "--cache", str(cache_dir))
    )
    ts_ch = {int(k): v for k, v in t2s["chars"].items()}
    ts_ph = t2s["phrases"]
    ts_trans = str.maketrans(ts_ch)
    max_ph_len = max((len(k) for k in ts_ph), default=0)

    titles: set[str] = set()
    parquets = sorted(wiki_parquet_dir.glob("*.parquet"))
    if not parquets:
        raise FileNotFoundError(f"No *.parquet files found in {wiki_parquet_dir}")
    for p in parquets:
        pf = pq.ParquetFile(p)
        for g in range(pf.num_row_groups):
            tab = pf.read_row_group(g, columns=["id", "title"])
            for doc_id, title in zip(
                tab.column(0).to_pylist(), tab.column(1).to_pylist()
            ):
                if not title:
                    continue
                if corpus_split("wikipedia", doc_id) != "train":
                    continue
                t = _PAREN_DISAMBIG_RE.sub("", title.strip())
                if 2 <= len(t) <= 8 and is_han_word(t):
                    t = _convert_t2s(t, ts_trans, ts_ph, max_ph_len)
                    if (
                        2 <= len(t) <= 8
                        and is_common_bmp_han(t)
                        and not _has_jp_shinjitai(t, jp_shinjitai)
                        and t[0] not in BAN_START_CHARS
                        and t[-1] not in BAN_END_CHARS
                        and not _is_taiwan_zhu_variant(t, static_zhu_words)
                    ):
                        titles.add(t)
    return titles


def load_static_lexicon(
    cache_dir: Path,
) -> tuple[Path, dict[str, int], set[str], dict[str, int], set[str], frozenset[str]]:
    """Load pinned jieba, CC-CEDICT, THUOCL, reading_overrides.tsv, and JP Shinjitai via sebtype-data."""
    lex = json.loads(
        _run_sebtype_data("chinese", "dump-static-lexicon", "--cache", str(cache_dir))
    )
    return (
        Path(lex["jieba_path"]),
        lex["jieba_freq"],
        set(lex["cedict_words"]),
        lex["thuocl_freq"],
        set(lex["phrase_overrides"]),
        frozenset(lex["jp_shinjitai"]),
    )


def write_combined_jieba_dict(
    out_path: Path,
    jieba_path: Path,
    jieba_freq: dict[str, int],
    extra_words: dict[str, int],
    jp_shinjitai: frozenset[str] = frozenset(),
) -> None:
    """Write a deterministic jieba dictionary combining base dict.txt with extra lexical words.

    Uses jieba's suggest_freq(w, tune=False) so added multi-char words are segmented as whole tokens
    rather than shredded into sub-tokens, while keeping frequencies modest and calibrated.
    """
    import jieba

    jieba.setLogLevel(60)
    tok = jieba.Tokenizer(dictionary=str(jieba_path))
    tok.initialize()

    base_lines = jieba_path.read_text(encoding="utf-8").splitlines()
    emitted: set[str] = set()
    with open(out_path, "w", encoding="utf-8") as out:
        for line in base_lines:
            parts = line.split()
            if (
                parts
                and len(parts[0]) >= 2
                and _has_jp_shinjitai(parts[0], jp_shinjitai)
            ):
                continue
            if parts and parts[0] in extra_words:
                w = parts[0]
                if 2 <= len(w) <= 8 and is_han_word(w):
                    base_f = (
                        int(parts[1]) if len(parts) >= 2 and parts[1].isdigit() else 0
                    )
                    sf = tok.suggest_freq(w, tune=False)
                    f = max(base_f, sf, extra_words[w])
                    pos = f" {parts[2]}" if len(parts) >= 3 else ""
                    out.write(f"{w} {f}{pos}\n")
                    emitted.add(w)
                    continue
            out.write(line + "\n")
        for w in sorted(extra_words.keys()):
            if (
                w in emitted
                or w in jieba_freq
                or not (2 <= len(w) <= 8)
                or not is_han_word(w)
                or _has_jp_shinjitai(w, jp_shinjitai)
            ):
                continue
            sf = tok.suggest_freq(w, tune=False)
            f = max(sf, extra_words[w])
            out.write(f"{w} {f}\n")


def _build_chunk_tasks(
    corpus_files: list[Path], workers: int
) -> list[tuple[str, int, int]]:
    """Split corpus files into ~workers large chunks for minimal IPC/merge overhead."""
    tasks: list[tuple[str, int, int]] = []
    for p in corpus_files:
        sz = p.stat().st_size
        if sz == 0:
            continue
        # Small files stay single-chunk; large files split cleanly into `workers` chunks
        n_chunks = 1 if sz < (32 << 20) else max(1, workers)
        step = sz // n_chunks
        for i in range(n_chunks):
            s = i * step
            e = (i + 1) * step if i + 1 < n_chunks else sz
            tasks.append((str(p), s, e))
    return tasks


# --- Pass 1: Tokenization + Candidate N-gram & Wikipedia Title Gathering ---

_P1_TOK = None
_P1_STATIC: set[str] = set()
_P1_STATIC_ZHU: frozenset[str] = frozenset()
_P1_JIEBA_WORDS: set[str] = set()
_P1_JP_SHINJITAI: frozenset[str] = frozenset()
_P1_WIKI: set[str] = set()
_P1_WIKI_PREF: set[str] = set()


def _init_p1(
    dict_path: str,
    static_set: set[str],
    static_zhu_words: frozenset[str],
    jieba_words: set[str],
    jp_shinjitai: frozenset[str],
    wiki_titles: set[str],
    wiki_prefixes: set[str],
) -> None:
    global \
        _P1_TOK, \
        _P1_STATIC, \
        _P1_STATIC_ZHU, \
        _P1_JIEBA_WORDS, \
        _P1_JP_SHINJITAI, \
        _P1_WIKI, \
        _P1_WIKI_PREF
    import jieba

    jieba.setLogLevel(60)
    _P1_TOK = jieba.Tokenizer(dictionary=dict_path)
    _P1_TOK.initialize()
    _P1_STATIC = static_set
    _P1_STATIC_ZHU = static_zhu_words
    _P1_JIEBA_WORDS = jieba_words
    _P1_JP_SHINJITAI = jp_shinjitai
    _P1_WIKI = wiki_titles
    _P1_WIKI_PREF = wiki_prefixes


def _process_p1_run(
    run: list[str],
    static: set[str],
    static_zhu: frozenset[str],
    jieba_words: set[str],
    jp_shinjitai: frozenset[str],
    wiki: set[str],
    wpref: set[str],
    bi: Counter[tuple[str, str]],
    tri: Counter[tuple[str, str, str]],
    quad: Counter[tuple[str, str, str, str]],
    wiki_hits: Counter[str],
    wiki_splits: Counter[tuple[str, ...]],
    line_wiki_seen: set[str],
) -> None:
    n = len(run)
    for i in range(n - 1):
        t0 = run[i]
        t1 = run[i + 1]
        l01 = len(t0) + len(t1)
        if l01 <= 5:
            w01 = t0 + t1
            if w01 not in static and not _is_fragment_tokens(
                (t0, t1), w01, static_zhu, jieba_words, jp_shinjitai
            ):
                bi[(t0, t1)] += 1
        # Pure 3-char (1+1+1) & 4-char (1+1+1+1) single-char token runs (e.g. 卫健委, 黄焖鸡, 哔哩哔哩)
        if len(t0) == 1 and len(t1) == 1 and i + 2 < n and len(run[i + 2]) == 1:
            t2 = run[i + 2]
            w012 = t0 + t1 + t2
            if w012 not in static and not _is_fragment_tokens(
                (t0, t1, t2), w012, static_zhu, jieba_words, jp_shinjitai
            ):
                tri[(t0, t1, t2)] += 1
            if i + 3 < n and len(run[i + 3]) == 1:
                t3 = run[i + 3]
                w0123 = w012 + t3
                if w0123 not in static and not _is_fragment_tokens(
                    (t0, t1, t2, t3), w0123, static_zhu, jieba_words, jp_shinjitai
                ):
                    quad[(t0, t1, t2, t3)] += 1
        # Token-aligned Wikipedia titles (2..8 chars) with full boundary-ban & fragment hygiene
        if wpref and t0 in wpref:
            acc = t0
            for j in range(i + 1, min(n, i + 8)):
                acc += run[j]
                if len(acc) > 8:
                    break
                if acc in wiki and acc not in static:
                    toks = tuple(run[i : j + 1])
                    if not _is_fragment_tokens(
                        toks, acc, static_zhu, jieba_words, jp_shinjitai
                    ):
                        wiki_hits[acc] += 1
                        wiki_splits[toks] += 1
                        line_wiki_seen.add(acc)
                if acc not in wpref:
                    break


def _pass1_chunk(
    args: tuple[str, int, int],
) -> tuple[
    bool,
    Counter[str],
    Counter[tuple[str, str]],
    Counter[tuple[str, str, str]],
    Counter[tuple[str, str, str, str]],
    Counter[str],
    Counter[tuple[str, ...]],
    Counter[str],
]:
    path, start, end = args
    # Exclude Wikipedia, Wikisource, and synthetic-colloquial from the non-Wikipedia discovery bonus
    is_non_wiki = Path(path).stem not in {
        "wikipedia",
        "wikisource",
        "synthetic-colloquial",
    }
    cut = _P1_TOK.cut
    static = _P1_STATIC
    static_zhu = _P1_STATIC_ZHU
    jieba_words = _P1_JIEBA_WORDS
    jp_shinjitai = _P1_JP_SHINJITAI
    wiki = _P1_WIKI
    wpref = _P1_WIKI_PREF

    uni: Counter[str] = Counter()
    bi: Counter[tuple[str, str]] = Counter()
    tri: Counter[tuple[str, str, str]] = Counter()
    quad: Counter[tuple[str, str, str, str]] = Counter()
    wiki_hits: Counter[str] = Counter()
    wiki_splits: Counter[tuple[str, ...]] = Counter()
    wiki_lines: Counter[str] = Counter()

    with open(path, "rb") as f:
        f.seek(start)
        if start:
            f.readline()
        while f.tell() <= end:
            raw = f.readline()
            if not raw:
                break
            line = raw.decode("utf-8", errors="ignore").strip()
            if not line:
                continue
            run: list[str] = []
            line_wiki_seen: set[str] = set()
            for tok in cut(line, HMM=False):
                if is_han_word(tok):
                    uni[tok] += 1
                    run.append(tok)
                else:
                    if len(run) >= 2:
                        _process_p1_run(
                            run,
                            static,
                            static_zhu,
                            jieba_words,
                            jp_shinjitai,
                            wiki,
                            wpref,
                            bi,
                            tri,
                            quad,
                            wiki_hits,
                            wiki_splits,
                            line_wiki_seen,
                        )
                    run.clear()
            if len(run) >= 2:
                _process_p1_run(
                    run,
                    static,
                    static_zhu,
                    jieba_words,
                    jp_shinjitai,
                    wiki,
                    wpref,
                    bi,
                    tri,
                    quad,
                    wiki_hits,
                    wiki_splits,
                    line_wiki_seen,
                )
            for w in line_wiki_seen:
                wiki_lines[w] += 1
    return is_non_wiki, uni, bi, tri, quad, wiki_hits, wiki_splits, wiki_lines


# --- Pass 2: Fast Left/Right Character Branching Entropy for PMI Candidates ---

_P2_LEN2: set[str] = set()
_P2_P2_LONGER: set[str] = set()
_P2_LONGER_BY_LEN: dict[int, set[str]] = {}
_P2_LONGER_LENS: list[int] = []


def _init_p2(cands_by_len: dict[int, set[str]]) -> None:
    global _P2_LEN2, _P2_P2_LONGER, _P2_LONGER_BY_LEN, _P2_LONGER_LENS
    _P2_LEN2 = cands_by_len.get(2, set())
    _P2_LONGER_BY_LEN = {k: v for k, v in cands_by_len.items() if k >= 3 and v}
    _P2_LONGER_LENS = sorted(_P2_LONGER_BY_LEN.keys())
    p2_longer: set[str] = set()
    for s in _P2_LONGER_BY_LEN.values():
        for w in s:
            p2_longer.add(w[:2])
    _P2_P2_LONGER = p2_longer


def _pass2_chunk(
    args: tuple[str, int, int],
) -> tuple[dict[str, dict[str, int]], dict[str, dict[str, int]]]:
    path, start, end = args
    len2 = _P2_LEN2
    p2_longer = _P2_P2_LONGER
    longer_by_len = _P2_LONGER_BY_LEN
    longer_lens = _P2_LONGER_LENS

    left_c: dict[str, dict[str, int]] = {}
    right_c: dict[str, dict[str, int]] = {}

    with open(path, "rb") as f:
        f.seek(start)
        if start:
            f.readline()
        while f.tell() <= end:
            raw = f.readline()
            if not raw:
                break
            line = raw.decode("utf-8", errors="ignore").strip()
            L = len(line)
            if L < 2:
                continue
            for i in range(L - 1):
                sub2 = line[i : i + 2]
                if sub2 in len2:
                    lc = line[i - 1] if i > 0 else "^"
                    rc = line[i + 2] if i + 2 < L else "$"
                    d = left_c.get(sub2)
                    if d is None:
                        left_c[sub2] = {lc: 1}
                    else:
                        d[lc] = d.get(lc, 0) + 1
                    d = right_c.get(sub2)
                    if d is None:
                        right_c[sub2] = {rc: 1}
                    else:
                        d[rc] = d.get(rc, 0) + 1
                if sub2 in p2_longer:
                    for clen in longer_lens:
                        j = i + clen
                        if j > L:
                            break
                        sub = line[i:j]
                        if sub in longer_by_len[clen]:
                            lc = line[i - 1] if i > 0 else "^"
                            rc = line[j] if j < L else "$"
                            d = left_c.get(sub)
                            if d is None:
                                left_c[sub] = {lc: 1}
                            else:
                                d[lc] = d.get(lc, 0) + 1
                            d = right_c.get(sub)
                            if d is None:
                                right_c[sub] = {rc: 1}
                            else:
                                d[rc] = d.get(rc, 0) + 1
    return left_c, right_c


def discover_modern_lexicon(
    *,
    corpus_files: list[Path],
    static_dict_path: Path,
    static_set: set[str],
    static_zhu_words: frozenset[str],
    jieba_words: set[str],
    jp_shinjitai: frozenset[str],
    wiki_titles: set[str],
    workers: int,
    min_wiki_count: int,
    min_wiki_lines: int,
    min_wiki_pmi: float,
    min_pmi_count: int,
    min_pmi: float,
    min_suffix_pmi: float,
    min_strict_suffix_pmi: float,
    min_entropy: float,
    min_low_count_entropy: float,
    max_wiki_discovered: int,
    max_pmi_discovered: int,
) -> tuple[dict[str, tuple[str, int, float, float]], dict]:
    """Run deterministic 2-pass zero-GPL lexical discovery over train corpus + Wikipedia titles.

    Returns (discovered_map, stats) where discovered_map[word] = (source, raw_count, pmi, min_entropy).
    """
    t0 = time.time()
    wiki_prefixes: set[str] = set()
    for t in wiki_titles:
        for k in range(1, len(t) + 1):
            wiki_prefixes.add(t[:k])

    tasks = _build_chunk_tasks(corpus_files, workers)
    print(
        f"Discovery Pass 1: scanning {len(corpus_files)} train files ({len(tasks)} chunks, {len(wiki_titles):,} wiki titles)...",
        flush=True,
    )
    uni: Counter[str] = Counter()
    bi: Counter[tuple[str, str]] = Counter()
    tri: Counter[tuple[str, str, str]] = Counter()
    quad: Counter[tuple[str, str, str, str]] = Counter()
    bi_nw: Counter[tuple[str, str]] = Counter()
    tri_nw: Counter[tuple[str, str, str]] = Counter()
    quad_nw: Counter[tuple[str, str, str, str]] = Counter()
    wiki_hits: Counter[str] = Counter()
    wiki_splits: Counter[tuple[str, ...]] = Counter()
    wiki_lines: Counter[str] = Counter()
    wiki_nonwiki_hits: Counter[str] = Counter()

    with mp.Pool(
        min(workers, len(tasks)),
        initializer=_init_p1,
        initargs=(
            str(static_dict_path),
            static_set,
            static_zhu_words,
            jieba_words,
            jp_shinjitai,
            wiki_titles,
            wiki_prefixes,
        ),
    ) as pool:
        for is_non_wiki, u, b, t, q, wh, ws, wl in pool.imap(_pass1_chunk, tasks):
            uni.update(u)
            bi.update(b)
            tri.update(t)
            quad.update(q)
            wiki_hits.update(wh)
            wiki_splits.update(ws)
            wiki_lines.update(wl)
            if is_non_wiki:
                bi_nw.update(b)
                tri_nw.update(t)
                quad_nw.update(q)
                wiki_nonwiki_hits.update(wh)

    tot_tok = float(sum(uni.values())) or 1.0
    print(
        f"  [{time.time() - t0:.1f}s] Pass 1 done: tokens={int(tot_tok):,}, bi={len(bi):,}, tri={len(tri):,}, quad={len(quad):,}, wiki_hits={len(wiki_hits):,}",
        flush=True,
    )

    # 1. Corpus-attested Wikipedia titles with boundary bans + positive-PMI cohesion gate
    wiki_best_split: dict[str, tuple[int, tuple[str, ...]]] = {}
    for toks, sc in sorted(wiki_splits.items()):
        w = "".join(toks)
        prev = wiki_best_split.get(w)
        if prev is None or sc > prev[0] or (sc == prev[0] and toks < prev[1]):
            wiki_best_split[w] = (sc, toks)

    wiki_ranked: list[tuple[int, int, int, float, str]] = []
    wiki_pmi_rejected = 0
    for w in sorted(wiki_hits.keys()):
        c = wiki_hits[w]
        lc = wiki_lines.get(w, 0)
        nw = wiki_nonwiki_hits.get(w, 0)
        if not (
            (c >= min_wiki_count and lc >= min_wiki_lines) or (nw >= 3 and lc >= 2)
        ):
            continue
        split_entry = wiki_best_split.get(w)
        if split_entry is None:
            continue
        sc, toks = split_entry
        k = len(toks)
        denom = 1.0
        for tok in toks:
            denom *= max(uni[tok], 1)
        wpmi = (1.0 / (k - 1)) * math.log((sc * (tot_tok ** (k - 1))) / denom)
        if wpmi < min_wiki_pmi:
            wiki_pmi_rejected += 1
            continue
        wiki_ranked.append((1 if nw >= 2 else 0, lc + 5 * nw, c, wpmi, w))
    wiki_ranked.sort(key=lambda x: (-x[0], -x[1], -x[2], -x[3], x[4]))
    wiki_total_passed = len(wiki_ranked)
    wiki_accepted: dict[str, tuple[int, float]] = {
        w: (c, wpmi)
        for _nw_flag, _lc_score, c, wpmi, w in wiki_ranked[:max_wiki_discovered]
    }

    # 2. Pre-filter PMI compound candidates (excluding words already accepted as Wiki titles)
    # Deterministic deduplication across token splits via (weighted_c, raw_c, kind_priority, pmi, toks).
    pmi_cands: dict[str, tuple[int, int, float, str, tuple[str, ...]]] = {}

    def _consider_pmi(
        w: str, c: int, c_nw: int, pmi: float, kind: str, toks: tuple[str, ...]
    ) -> None:
        key_new = (c + 10 * c_nw, c, KIND_PRIORITY[kind], pmi, toks)
        prev = pmi_cands.get(w)
        if prev is None:
            pmi_cands[w] = (c, c_nw, pmi, kind, toks)
            return
        pc, pc_nw, ppmi, pkind, ptoks = prev
        key_old = (pc + 10 * pc_nw, pc, KIND_PRIORITY[pkind], ppmi, ptoks)
        if key_new > key_old:
            pmi_cands[w] = (c, c_nw, pmi, kind, toks)

    for (t0s, t1s), c in sorted(bi.items()):
        if c < 3:
            continue
        w = t0s + t1s
        if w in wiki_accepted:
            continue
        c_nw = bi_nw.get((t0s, t1s), 0)
        is_suffix = len(t1s) == 1 and t1s in PRODUCTIVE_SUFFIX_CHARS
        is_strict_noun_sfx = (
            len(t0s) == 2 and len(t1s) == 1 and t1s in STRICT_NOUN_SUFFIXES
        )
        if not is_suffix and c < 8 and not (c_nw >= 3 and c >= 5):
            continue
        pmi = math.log((c * tot_tok) / (uni[t0s] * uni[t1s]))
        if len(w) >= 4:
            if is_suffix and c >= 20 and pmi >= max(min_suffix_pmi, 5.0):
                kind = "pmi_sfx"
            elif (c >= 15 and pmi >= 6.8) or (c >= 60 and pmi >= 6.0):
                kind = "pmi_bi"
            else:
                continue
        else:
            if (is_suffix and pmi >= min_suffix_pmi) or (
                is_strict_noun_sfx and c >= 5 and pmi >= min_strict_suffix_pmi
            ):
                kind = "pmi_sfx"
            elif (c >= 18 and pmi >= 3.8) or (c_nw >= 3 and c >= 6 and pmi >= 3.5):
                kind = "pmi_bi"
            elif (
                (c >= 30 and pmi >= 2.2)
                or (c >= 50 and pmi >= 1.5)
                or (c >= 100 and pmi >= 1.0)
            ):
                kind = "pmi_hi"
            else:
                continue
        _consider_pmi(w, c, c_nw, pmi, kind, (t0s, t1s))

    tri_pmi_floor = max(min_pmi, 4.5)
    for (t0s, t1s, t2s), c in sorted(tri.items()):
        c_nw = tri_nw.get((t0s, t1s, t2s), 0)
        if c < min_pmi_count and c_nw < 3:
            continue
        w = t0s + t1s + t2s
        if w in wiki_accepted:
            continue
        pmi = 0.5 * math.log((c * tot_tok * tot_tok) / (uni[t0s] * uni[t1s] * uni[t2s]))
        if pmi >= tri_pmi_floor:
            _consider_pmi(w, c, c_nw, pmi, "pmi_tri", (t0s, t1s, t2s))

    for (t0s, t1s, t2s, t3s), c in sorted(quad.items()):
        c_nw = quad_nw.get((t0s, t1s, t2s, t3s), 0)
        if c < min_pmi_count and c_nw < 3:
            continue
        w = t0s + t1s + t2s + t3s
        if w in wiki_accepted:
            continue
        pmi = (1.0 / 3.0) * math.log(
            (c * (tot_tok**3)) / (uni[t0s] * uni[t1s] * uni[t2s] * uni[t3s])
        )
        if pmi >= tri_pmi_floor:
            _consider_pmi(w, c, c_nw, pmi, "pmi_quad", (t0s, t1s, t2s, t3s))

    # Free Pass 1 memory before spawning Pass 2 workers!
    del (
        uni,
        bi,
        tri,
        quad,
        bi_nw,
        tri_nw,
        quad_nw,
        wiki_hits,
        wiki_splits,
        wiki_best_split,
        wiki_lines,
        wiki_nonwiki_hits,
        wiki_prefixes,
        wiki_ranked,
    )
    gc.collect()

    print(
        f"  [{time.time() - t0:.1f}s] Pre-filter: wiki_accepted={len(wiki_accepted):,} "
        f"(passed={wiki_total_passed:,}, pmi_rejected={wiki_pmi_rejected:,}), pmi_cands={len(pmi_cands):,}",
        flush=True,
    )

    # 3. Pass 2: Left & right character branching entropy on PMI candidates (deterministic pool.imap)
    cands_by_len: dict[int, set[str]] = defaultdict(set)
    for w in pmi_cands:
        cands_by_len[len(w)].add(w)

    print(
        f"Discovery Pass 2: branching entropy for {len(pmi_cands):,} PMI candidates...",
        flush=True,
    )
    left_all: dict[str, dict[str, int]] = {}
    right_all: dict[str, dict[str, int]] = {}
    with mp.Pool(
        min(workers, len(tasks)),
        initializer=_init_p2,
        initargs=(dict(cands_by_len),),
    ) as pool:
        for lc, rc in pool.imap(_pass2_chunk, tasks):
            for w, d in lc.items():
                dst = left_all.get(w)
                if dst is None:
                    left_all[w] = d
                else:
                    for ch, v in d.items():
                        dst[ch] = dst.get(ch, 0) + v
            for w, d in rc.items():
                dst = right_all.get(w)
                if dst is None:
                    right_all[w] = d
                else:
                    for ch, v in d.items():
                        dst[ch] = dst.get(ch, 0) + v

    print(f"  [{time.time() - t0:.1f}s] Pass 2 done.", flush=True)

    # 4. Assemble accepted discovered lexicon
    discovered: dict[str, tuple[str, int, float, float]] = {}
    n_wiki_kept = 0
    n_pmi_kept = 0

    for w, (c, wpmi) in wiki_accepted.items():
        discovered[w] = ("wiki", c, wpmi, 0.0)
        n_wiki_kept += 1

    pmi_sfx_passed: list[tuple[float, int, str, str, float, float]] = []
    pmi_other_passed: list[tuple[float, int, str, str, float, float]] = []
    for w in sorted(pmi_cands.keys()):
        c, c_nw, pmi, kind, _toks = pmi_cands[w]
        hl = _shannon_entropy(left_all.get(w, {}))
        hr = _shannon_entropy(right_all.get(w, {}))
        mh = min(hl, hr)
        mxh = max(hl, hr)
        if kind == "pmi_hi":
            passed = mh >= (3.0 if (pmi < 2.0 and c >= 60) else 2.6)
        elif kind == "pmi_sfx":
            if len(w) >= 4:
                passed = mh >= 1.8
            else:
                passed = mh >= 0.80 or (mxh >= 1.8 and mh >= 0.50)
        elif kind == "pmi_bi":
            if len(w) >= 4:
                passed = mh >= 2.2
            else:
                passed = (
                    mh >= max(min_entropy, 2.1)
                    or (c_nw >= 3 and mh >= 0.85)
                    or (c >= 50 and pmi >= 3.8 and mxh >= 2.5 and mh >= 0.85)
                )
        else:  # pmi_tri, pmi_quad
            passed = mh >= min_low_count_entropy
        if not passed:
            continue
        # Prioritize cohesive 2-3 char everyday compounds by frequency * context freedom * PMI
        len_bonus = 2.0 if len(w) == 2 else 1.4 if len(w) == 3 else 1.0
        score = (
            float(c + 10 * c_nw) * min(max(mh, 0.5), 3.5) * max(pmi, 1.0) * len_bonus
        )
        entry = (score, c, w, kind, pmi, mh)
        if kind == "pmi_sfx":
            pmi_sfx_passed.append(entry)
        else:
            pmi_other_passed.append(entry)

    pmi_sfx_passed.sort(key=lambda x: (-x[0], -x[1], x[2]))
    pmi_other_passed.sort(key=lambda x: (-x[0], -x[1], x[2]))
    sfx_quota = min(len(pmi_sfx_passed), max_pmi_discovered // 5)
    other_quota = max(0, max_pmi_discovered - sfx_quota)
    pmi_selected = pmi_sfx_passed[:sfx_quota] + pmi_other_passed[:other_quota]
    pmi_total_passed = len(pmi_sfx_passed) + len(pmi_other_passed)
    for _sc, c, w, kind, pmi, mh in pmi_selected:
        discovered[w] = (kind, c, pmi, mh)
        n_pmi_kept += 1

    del left_all, right_all, pmi_cands
    gc.collect()

    stats = {
        "wiki_titles_loaded": len(wiki_titles),
        "wiki_passed_pmi": wiki_total_passed,
        "wiki_pmi_rejected": wiki_pmi_rejected,
        "wiki_accepted": n_wiki_kept,
        "pmi_sfx_passed_entropy": len(pmi_sfx_passed),
        "pmi_sfx_accepted": sfx_quota,
        "pmi_other_passed_entropy": len(pmi_other_passed),
        "pmi_passed_entropy": pmi_total_passed,
        "pmi_accepted": n_pmi_kept,
        "total_discovered": len(discovered),
        "tot_tokens_pass1": int(tot_tok),
    }
    print(
        f"  [{time.time() - t0:.1f}s] Discovered {len(discovered):,} modern words "
        f"(wiki={n_wiki_kept:,}/{wiki_total_passed:,}, pmi+entropy={n_pmi_kept:,} "
        f"[sfx={sfx_quota:,}/{len(pmi_sfx_passed):,}] / {pmi_total_passed:,} passed)",
        flush=True,
    )
    return discovered, stats


# --- Final Counting Pass (Full-Lexicon Segmentation, HMM=False) ---

_COUNT_TOK = None
_COUNT_TOK_DICT: str | None = None


def _init_count(jieba_dict: str | None) -> None:
    global _COUNT_TOK, _COUNT_TOK_DICT
    if _COUNT_TOK is not None and _COUNT_TOK_DICT == jieba_dict:
        return
    import jieba

    jieba.setLogLevel(60)
    _COUNT_TOK = (
        jieba.Tokenizer(dictionary=jieba_dict) if jieba_dict else jieba.Tokenizer()
    )
    _COUNT_TOK.initialize()
    _COUNT_TOK_DICT = jieba_dict


def _count_chunk(
    args: tuple[str, int, int],
) -> tuple[Counter[str], Counter[tuple[str, str]]]:
    path, start, end = args
    cut = _COUNT_TOK.cut
    uni: Counter[str] = Counter()
    bi: Counter[tuple[str, str]] = Counter()
    with open(path, "rb") as f:
        f.seek(start)
        if start:
            f.readline()
        while f.tell() <= end:
            raw = f.readline()
            if not raw:
                break
            line = raw.decode("utf-8", errors="ignore").strip()
            if not line:
                continue
            prev: str | None = None
            for tok in cut(line, HMM=False):
                if is_han_word(tok):
                    uni[tok] += 1
                    if prev is not None:
                        bi[(prev, tok)] += 1
                    prev = tok
                else:
                    prev = None
    return uni, bi


def count_file(
    path: Path, workers: int, jieba_dict: str | None
) -> tuple[Counter[str], Counter[tuple[str, str]]]:
    size = path.stat().st_size
    if size == 0:
        return Counter(), Counter()
    max_w = min(workers, 12)
    n_chunks = 1 if size < (16 << 20) else max(1, min(max_w, size // (16 << 20) + 1))
    step = size // n_chunks
    tasks = [
        (str(path), i * step, (i + 1) * step if i + 1 < n_chunks else size)
        for i in range(n_chunks)
    ]
    if len(tasks) == 1:
        _init_count(jieba_dict)
        return _count_chunk(tasks[0])
    uni: Counter[str] = Counter()
    bi: Counter[tuple[str, str]] = Counter()
    ctx = mp.get_context("spawn")
    with ctx.Pool(len(tasks), initializer=_init_count, initargs=(jieba_dict,)) as pool:
        for u, b in pool.imap(_count_chunk, tasks):
            uni.update(u)
            bi.update(b)
    return uni, bi


def verify_no_overlap(corpus_dir: Path, dev_dir: Path | None) -> dict:
    sys.path.insert(0, str(REPO / "tools/chinese-lm"))
    import overlap

    sets_dirs = [REPO / "android/test/chinese-lm/sets"]
    if dev_dir and dev_dir.is_dir():
        sets_dirs.append(dev_dir)
    items, tails = overlap.harness(sets_dirs)
    leaked_lines, hit_items, hit_tails = overlap.scan_corpus(corpus_dir, items, tails)
    result = {
        "sets_dirs": [str(d) for d in sets_dirs],
        "total_items_checked": len(items),
        "leaked_lines": leaked_lines,
        "leaked_items": len(hit_items),
        "next_tail_hits": len(hit_tails),
        "next_tails_total": len(tails),
    }
    if leaked_lines > 0:
        raise RuntimeError(
            f"overlap check FAILED: {leaked_lines} leaking lines ({len(hit_items)} / {len(items)} items)"
        )
    return result


def parse_weights(spec: str | None) -> dict[str, float]:
    weights = dict(DEFAULT_WEIGHTS)
    if not spec:
        return weights
    for item in spec.split(","):
        item = item.strip()
        if not item:
            continue
        k, v = item.split("=", 1)
        weights[k.strip()] = float(v.strip())
    return weights


def git_head() -> str:
    try:
        return subprocess.check_output(
            ["git", "-C", str(REPO), "rev-parse", "HEAD"], text=True
        ).strip()
    except Exception:
        return "unknown"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--corpus-dir",
        type=Path,
        required=True,
        help="Directory of train-split *.txt files",
    )
    ap.add_argument("--out", type=Path, required=True, help="Output 4-column TSV path")
    ap.add_argument(
        "--dev-dir",
        type=Path,
        default=None,
        help="Optional dev sets dir for overlap check",
    )
    ap.add_argument(
        "--cache",
        type=Path,
        default=Path.home() / "scratch/SebType/cache",
        help="Pinned dictionary source cache directory (jieba/CEDICT/THUOCL/OpenCC)",
    )
    ap.add_argument(
        "--wiki-parquet-dir",
        type=Path,
        default=None,
        help="Optional directory of wikipedia/20231101.zh/*.parquet for train-split title discovery",
    )
    ap.add_argument(
        "--no-discover",
        action="store_true",
        help="Skip Wikipedia/PMI lexical discovery (still uses full static lexicon if --cache exists)",
    )
    ap.add_argument(
        "--discover-out",
        type=Path,
        default=None,
        help="Optional output TSV path for discovered modern lexicon diagnostics",
    )
    ap.add_argument("--min-wiki-count", type=int, default=12)
    ap.add_argument("--min-wiki-lines", type=int, default=6)
    ap.add_argument("--min-wiki-pmi", type=float, default=0.1)
    ap.add_argument("--min-pmi-count", type=int, default=5)
    ap.add_argument("--min-pmi", type=float, default=4.0)
    ap.add_argument("--min-suffix-pmi", type=float, default=3.0)
    ap.add_argument("--min-strict-suffix-pmi", type=float, default=1.0)
    ap.add_argument("--min-entropy", type=float, default=1.0)
    ap.add_argument("--min-low-count-entropy", type=float, default=0.65)
    ap.add_argument("--max-wiki-discovered", type=int, default=200_000)
    ap.add_argument("--max-pmi-discovered", type=int, default=200_000)
    ap.add_argument(
        "--per-source-cache",
        type=Path,
        default=None,
        help="Optional cache dir for per-source .pkl counts",
    )
    ap.add_argument(
        "--jieba-dict",
        type=Path,
        default=None,
        help="Optional explicit jieba dict.txt (overrides automatic full-lexicon construction)",
    )
    ap.add_argument(
        "--weights",
        type=str,
        default=None,
        help="Comma-separated source=weight overrides",
    )
    ap.add_argument(
        "--min-bi-raw", type=int, default=3, help="Minimum raw bigram count to emit"
    )
    ap.add_argument(
        "--max-bigrams", type=int, default=3_000_000, help="Max bigrams written to TSV"
    )
    ap.add_argument(
        "--workers", type=int, default=12, help="Parallel tokenization workers"
    )
    ap.add_argument(
        "--skip-overlap",
        action="store_true",
        help="Skip overlap check (only for cached ablations)",
    )
    ap.add_argument(
        "--record", type=Path, default=None, help="Optional JSON provenance record path"
    )
    ap.add_argument(
        "--corpus-note",
        type=str,
        default=None,
        help="Optional provenance note recorded in TSV # meta and JSON record (e.g. overlap pre-filter note)",
    )
    args = ap.parse_args()

    t0 = time.time()
    weights_cfg = parse_weights(args.weights)

    corpus_files = sorted(
        p
        for p in args.corpus_dir.glob("*.txt")
        if not p.name.endswith(".dev.txt") and p.stem not in EXCLUDED_STEMS
    )
    if not corpus_files:
        raise SystemExit(f"No train-split *.txt files found in {args.corpus_dir}")

    overlap_info: dict | None = None
    if not args.skip_overlap:
        print(
            f"Checking overlap across {len(corpus_files)} train-split files...",
            flush=True,
        )
        overlap_info = verify_no_overlap(args.corpus_dir, args.dev_dir)
        print(
            f"PASS overlap: 0 leaking lines (0 / {overlap_info['total_items_checked']} items)",
            flush=True,
        )

    # Normalize configured weights over the sources actually present
    present_names = [p.stem for p in corpus_files]
    raw_w = {name: weights_cfg.get(name, 0.0) for name in present_names}
    sum_w = sum(raw_w.values())
    if sum_w <= 0:
        raise SystemExit("Configured weights sum to 0 for present sources")
    norm_w = {k: v / sum_w for k, v in raw_w.items()}
    active_files = [p for p in corpus_files if norm_w[p.stem] > 0]

    discovery_stats: dict | None = None
    discovered_words: dict[str, tuple[str, int, float, float]] = {}
    wiki_parquet_rev: str | None = None
    wiki_parquet_manifest_sha: str | None = None
    wiki_parquet_files: list[dict] | None = None

    with tempfile.TemporaryDirectory(prefix="sebtype_zh_lex_") as tmpdir:
        tmp_path = Path(tmpdir)
        jieba_dict: str | None = None
        jieba_dict_sha = "bundled"
        cache_dir = args.cache.expanduser()
        jieba_path, jieba_freq, cedict_set, thuocl_freq, ov_set, jp_shinjitai = (
            load_static_lexicon(cache_dir)
        )

        if args.jieba_dict:
            filtered_dict_path = tmp_path / "filtered_jieba.txt"
            with (
                open(args.jieba_dict, encoding="utf-8") as fin,
                open(filtered_dict_path, "w", encoding="utf-8") as fout,
            ):
                for line in fin:
                    parts = line.split()
                    if (
                        parts
                        and len(parts[0]) >= 2
                        and _has_jp_shinjitai(parts[0], jp_shinjitai)
                    ):
                        continue
                    fout.write(line)
            jieba_dict = str(filtered_dict_path)
            jieba_dict_sha = sha256_file(filtered_dict_path)
        else:
            # Build full candidate lexicon (jieba ∪ CC-CEDICT ∪ THUOCL ∪ reading_overrides [∪ discovered])
            static_extra: dict[str, int] = {}
            for w in cedict_set | set(thuocl_freq.keys()) | ov_set:
                if (
                    w in jieba_freq
                    or not (2 <= len(w) <= 8)
                    or not is_han_word(w)
                    or _has_jp_shinjitai(w, jp_shinjitai)
                ):
                    continue
                tf = thuocl_freq.get(w, 0)
                static_extra[w] = max(10 if w in ov_set else 5, min(500, tf // 100))

            static_dict_path = tmp_path / "static_jieba.txt"
            write_combined_jieba_dict(
                static_dict_path, jieba_path, jieba_freq, static_extra, jp_shinjitai
            )
            # Align discovery exclusion with build.py survival thresholds (jf >= 5, tf >= 20)
            # so low-weight jieba/THUOCL words (e.g. 个税 jf=3, 内卷 jf=3) are discovered & upgraded
            strong_jieba = {w for w, f in jieba_freq.items() if f >= 5}
            strong_thuocl = {w for w, f in thuocl_freq.items() if f >= 20}
            static_set = strong_jieba | cedict_set | strong_thuocl | ov_set
            print(
                f"[{time.time() - t0:.1f}s] Built static lexicon for jieba: {len(static_set):,} strong static words "
                f"(+{len(static_extra):,} from CEDICT/THUOCL/overrides, {len(jp_shinjitai)} JP Shinjitai chars filtered)",
                flush=True,
            )

            if not args.no_discover:
                static_zhu_words = frozenset(
                    w for w in static_set if len(w) >= 2 and "著" in w
                )
                jieba_words = set(jieba_freq.keys())
                wiki_titles: set[str] = set()
                if args.wiki_parquet_dir:
                    wiki_dir = args.wiki_parquet_dir.expanduser()
                    wiki_parquet_rev = detect_wiki_parquet_revision(wiki_dir)
                    wiki_parquet_manifest_sha, wiki_parquet_files = hash_wiki_parquets(
                        wiki_dir
                    )
                    wiki_titles = load_wiki_train_titles(
                        wiki_dir, cache_dir, static_zhu_words, jp_shinjitai
                    )
                    rev_disp = (
                        wiki_parquet_rev[:8] if wiki_parquet_rev else "unverified"
                    )
                    print(
                        f"[{time.time() - t0:.1f}s] Loaded {len(wiki_titles):,} simplified train-split Wikipedia titles "
                        f"(rev={rev_disp}, manifest_sha256={wiki_parquet_manifest_sha[:16]}...)",
                        flush=True,
                    )
                discovered_words, discovery_stats = discover_modern_lexicon(
                    corpus_files=active_files,
                    static_dict_path=static_dict_path,
                    static_set=static_set,
                    static_zhu_words=static_zhu_words,
                    jieba_words=jieba_words,
                    jp_shinjitai=jp_shinjitai,
                    wiki_titles=wiki_titles,
                    workers=args.workers,
                    min_wiki_count=args.min_wiki_count,
                    min_wiki_lines=args.min_wiki_lines,
                    min_wiki_pmi=args.min_wiki_pmi,
                    min_pmi_count=args.min_pmi_count,
                    min_pmi=args.min_pmi,
                    min_suffix_pmi=args.min_suffix_pmi,
                    min_strict_suffix_pmi=args.min_strict_suffix_pmi,
                    min_entropy=args.min_entropy,
                    min_low_count_entropy=args.min_low_count_entropy,
                    max_wiki_discovered=args.max_wiki_discovered,
                    max_pmi_discovered=args.max_pmi_discovered,
                )
                if args.discover_out:
                    args.discover_out.parent.mkdir(parents=True, exist_ok=True)
                    with open(args.discover_out, "w", encoding="utf-8") as df:
                        for w in sorted(
                            discovered_words.keys(),
                            key=lambda x: (-discovered_words[x][1], x),
                        ):
                            src, cnt, pmi, mh = discovered_words[w]
                            df.write(f"{w}\t{src}\t{cnt}\t{pmi:.3f}\t{mh:.3f}\n")
                    print(
                        f"Wrote {len(discovered_words):,} discovered words to {args.discover_out}",
                        flush=True,
                    )

                # Scale discovered Pass-1 counts into jieba's frequency space (~60M total)
                tot_j = float(sum(jieba_freq.values())) or 60_000_000.0
                tot_p1 = float(discovery_stats["tot_tokens_pass1"]) or 1.0
                full_extra = dict(static_extra)
                for w, (_src, cnt, _pmi, _mh) in discovered_words.items():
                    scaled = max(5, min(2000, int(round(cnt * tot_j / tot_p1))))
                    full_extra[w] = scaled
                full_dict_path = tmp_path / "full_jieba.txt"
                write_combined_jieba_dict(
                    full_dict_path, jieba_path, jieba_freq, full_extra, jp_shinjitai
                )
                jieba_dict = str(full_dict_path)
                jieba_dict_sha = sha256_file(full_dict_path)
                print(
                    f"[{time.time() - t0:.1f}s] Built full lexicon for jieba: "
                    f"{len(static_set) + len(discovered_words):,} total words (sha256={jieba_dict_sha[:16]}...)",
                    flush=True,
                )
            else:
                jieba_dict = str(static_dict_path)
                jieba_dict_sha = sha256_file(static_dict_path)

        if args.per_source_cache:
            args.per_source_cache.mkdir(parents=True, exist_ok=True)

        raw_uni: Counter[str] = Counter()
        raw_bi: Counter[tuple[str, str]] = Counter()
        mix_uni: dict[str, float] = {}
        mix_bi: dict[tuple[str, str], float] = {}
        source_meta: dict[str, dict] = {}

        import jieba as _jieba_meta

        jieba_version = getattr(_jieba_meta, "__version__", "unknown")
        extractor_sha = sha256_file(Path(__file__).resolve())

        print("Final Pass: full-lexicon unigram & bigram counting...", flush=True)
        # Process the largest file last so dead bigrams (< min_bi_raw and unseen in prior sources)
        # need not be inserted into raw_bi/mix_bi (bit-identical output, much lower peak RAM).
        count_order = sorted(active_files, key=lambda p: (p.stat().st_size, p.name))
        for idx, path in enumerate(count_order):
            is_last_source = idx == len(count_order) - 1
            name = path.stem
            w = norm_w[name]
            src_sha = sha256_file(path)
            cache_meta = (src_sha, extractor_sha, jieba_dict_sha, jieba_version)
            cache_tag = hashlib.sha256(
                "|".join(cache_meta).encode("utf-8")
            ).hexdigest()[:16]
            pkl = (
                (args.per_source_cache / f"{name}-{cache_tag}.pkl")
                if args.per_source_cache
                else None
            )
            uni = bi = None
            if pkl and pkl.is_file():
                with open(pkl, "rb") as f:
                    loaded = pickle.load(f)
                if (
                    isinstance(loaded, dict)
                    and loaded.get("cache_meta") == cache_meta
                    and "uni" in loaded
                    and "bi" in loaded
                ):
                    uni, bi = loaded["uni"], loaded["bi"]
            if uni is None or bi is None:
                uni, bi = count_file(path, args.workers, jieba_dict)
                if pkl:
                    with open(pkl, "wb") as f:
                        pickle.dump(
                            {"cache_meta": cache_meta, "uni": uni, "bi": bi},
                            f,
                            protocol=pickle.HIGHEST_PROTOCOL,
                        )

            tot_u = float(sum(uni.values())) or 1.0
            tot_b = float(sum(bi.values())) or 1.0
            print(
                f"  {name:20s}: norm_w={w:.4f}, raw_uni={int(tot_u):11,}, uniq_u={len(uni):8,}, uniq_b={len(bi):9,}",
                flush=True,
            )
            source_meta[name] = {
                "path": str(path.resolve()),
                "bytes": path.stat().st_size,
                "sha256": src_sha,
                "weight": round(w, 6),
                "raw_tokens": int(tot_u),
                "unique_unigrams": len(uni),
                "unique_bigrams": len(bi),
            }
            raw_uni.update(uni)
            inv_u = w / tot_u
            for k, v in uni.items():
                mix_uni[k] = mix_uni.get(k, 0.0) + v * inv_u
            inv_b = w / tot_b
            if is_last_source:
                min_bi = args.min_bi_raw
                for k, v in bi.items():
                    prev_rc = raw_bi.get(k, 0)
                    new_rc = prev_rc + v
                    if new_rc >= min_bi:
                        raw_bi[k] = new_rc
                        mix_bi[k] = mix_bi.get(k, 0.0) + v * inv_b
            else:
                raw_bi.update(bi)
                for k, v in bi.items():
                    mix_bi[k] = mix_bi.get(k, 0.0) + v * inv_b
            del uni, bi
            gc.collect()

    extract_params = {
        "no_discover": bool(args.no_discover),
        "wiki_parquet_revision": wiki_parquet_rev,
        "wiki_parquet_manifest_sha256": wiki_parquet_manifest_sha,
        "min_wiki_count": args.min_wiki_count,
        "min_wiki_lines": args.min_wiki_lines,
        "min_wiki_pmi": args.min_wiki_pmi,
        "min_pmi_count": args.min_pmi_count,
        "min_pmi": args.min_pmi,
        "min_suffix_pmi": args.min_suffix_pmi,
        "min_strict_suffix_pmi": args.min_strict_suffix_pmi,
        "min_entropy": args.min_entropy,
        "min_low_count_entropy": args.min_low_count_entropy,
        "max_wiki_discovered": args.max_wiki_discovered,
        "max_pmi_discovered": args.max_pmi_discovered,
        "min_bi_raw": args.min_bi_raw,
        "max_bigrams": args.max_bigrams,
    }

    args.out.parent.mkdir(parents=True, exist_ok=True)
    n_u = n_b = 0
    meta_payload: dict[str, object] = {
        "params": extract_params,
        "discovery": discovery_stats,
    }
    if args.corpus_note:
        meta_payload["corpus_note"] = args.corpus_note
    with open(args.out, "w", encoding="utf-8") as f:
        f.write(
            f"# meta: {json.dumps(meta_payload, sort_keys=True, ensure_ascii=False)}\n"
        )
        # Sort deterministically by (-mix_prob, -raw_cnt, word)
        for k in sorted(mix_uni.keys(), key=lambda x: (-mix_uni[x], -raw_uni[x], x)):
            if len(k) >= 2 and _has_jp_shinjitai(k, jp_shinjitai):
                continue
            rc = raw_uni[k]
            if len(k) == 1 or rc >= 2:
                f.write(f"U\t{k}\t{rc}\t{mix_uni[k]:.10e}\n")
                n_u += 1
        kept_bi = [
            (mix_bi[k], raw_bi[k], k)
            for k in mix_bi
            if raw_bi[k] >= args.min_bi_raw
            and not _has_jp_shinjitai(k[0], jp_shinjitai)
            and not _has_jp_shinjitai(k[1], jp_shinjitai)
        ]
        kept_bi.sort(key=lambda x: (-x[0], -x[1], x[2]))
        for mp_val, rc, (w1, w2) in kept_bi[: args.max_bigrams]:
            f.write(f"B\t{w1}\t{w2}\t{rc}\t{mp_val:.10e}\n")
            n_b += 1

    out_sha = sha256_file(args.out)
    print(
        f"[{time.time() - t0:.1f}s] Wrote {args.out}: {n_u:,} unigrams, {n_b:,} bigrams (sha256={out_sha[:16]}...)",
        flush=True,
    )

    if args.record:
        args.record.parent.mkdir(parents=True, exist_ok=True)
        rec = {
            "git_sha": git_head(),
            "command": sys.argv,
            "params": extract_params,
            "wiki_parquet_files": wiki_parquet_files,
            "overlap": overlap_info,
            "discovery": discovery_stats,
            "sources": source_meta,
            "output": {
                "path": str(args.out.resolve()),
                "sha256": out_sha,
                "unigrams": n_u,
                "bigrams": n_b,
                "min_bi_raw": args.min_bi_raw,
                "max_bigrams": args.max_bigrams,
            },
        }
        if args.corpus_note:
            rec["corpus_note"] = args.corpus_note
        args.record.write_text(
            json.dumps(rec, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
        )
        print(f"Wrote provenance record to {args.record}", flush=True)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
