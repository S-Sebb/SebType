#!/usr/bin/env python3
"""Builds SebType's openly licensed Japanese binary lexicon (ja.dict, SBJA v1) — zero GPL.

Sources (all pinned by version and verified by SHA-256; zero GPL/AGPL/NC):
  - SudachiDict v20261015 small_lex + core_lex (Apache-2.0): modern Japanese words,
    katakana loanwords, IT/brand terms, and named entities.
  - JMdict 3.6.2+20261201004531 (CC BY-SA 4.0, EDRDG via jmdict-simplified):
    common-word priority signals, 'uk' (usually written in kana alone) tags for
    hiragana-stay calibration, and supplementary reading variants.
  - Mozc OSS data (BSD-3-Clause Google rules/preedit/symbol/emoticon/single_kanji/
    emoji + permissive NAIST IPAdic/ICOT + Public Domain Okinawa dictionary):
    IME-calibrated POS system (id.def, 2,672 IDs), connection matrix
    (connection_single_column.txt), bunsetsu rules (boundary.def, segmenter.def),
    suffixes, reading corrections, romaji table, single kanji, symbols, emoticons,
    and user POS map.
  - Unicode CLDR Japanese emoji annotations (Unicode-3.0, android/app emoji.txt).
  - Optional --corpus-counts TSV: Stage 3 train-split unigram/bigram recalibration.

Output license: compiled ja.dict is CC BY-SA 4.0; this script is Apache-2.0.
Every network download uses curl --limit-rate 35M (<= 300 Mbit/s, tools/check-downloads.py).
"""

import argparse
import csv
import hashlib
import io
import json
import math
import re
import struct
import subprocess
import sys
import zipfile
import zlib
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
HERE = Path(__file__).resolve().parent

SUDACHI_VERSION = "20261015"
JMDICT_TAG = "3.6.2+20261201004531"
JMDICT_TAG_URL = "3.6.2%2B20261201004531"

SOURCES = {
    "sudachi_small": {
        "url": f"https://sudachi.s3.ap-northeast-1.amazonaws.com/sudachidict-raw/{SUDACHI_VERSION}/small_lex.zip",
        "sha256": "e14eb78decd7b059218735738a626c618388da3f1faedb62e5509a1ca1657041",
        "filename": f"sudachi-{SUDACHI_VERSION}-small_lex.zip",
        "license": "Apache-2.0",
        "desc": f"WorksApplications SudachiDict {SUDACHI_VERSION} small_lex.csv",
    },
    "sudachi_core": {
        "url": f"https://sudachi.s3.ap-northeast-1.amazonaws.com/sudachidict-raw/{SUDACHI_VERSION}/core_lex.zip",
        "sha256": "32c1dc51db66218fdd68975ec3ecbd806628bc1f027ba4834baabd548fae2bae",
        "filename": f"sudachi-{SUDACHI_VERSION}-core_lex.zip",
        "license": "Apache-2.0",
        "desc": f"WorksApplications SudachiDict {SUDACHI_VERSION} core_lex.csv",
    },
    "sudachi_legal": {
        "url": f"https://raw.githubusercontent.com/WorksApplications/SudachiDict/v{SUDACHI_VERSION}/LEGAL",
        "sha256": "725a8776b38e058b185e905594bc9a2437dbf3787df022fffeefedb9a84e4665",
        "filename": f"sudachi-{SUDACHI_VERSION}-LEGAL",
        "license": "Apache-2.0 + UniDic BSD-3 + NEologd notice",
        "desc": f"WorksApplications SudachiDict v{SUDACHI_VERSION} LEGAL notice",
    },
    "jmdict": {
        "url": f"https://github.com/scriptin/jmdict-simplified/releases/download/{JMDICT_TAG_URL}/jmdict-eng-{JMDICT_TAG_URL}.json.zip",
        "sha256": "2fcb30973bd818c0202c445f8206901375a1f574a829a350a27c1d5c7688fc3f",
        "filename": f"jmdict-eng-{JMDICT_TAG}.json.zip",
        "license": "CC BY-SA 4.0",
        "desc": f"EDRDG JMdict via jmdict-simplified ({JMDICT_TAG})",
    },
}

# Constants shared with core/src/ja_dict.h
MAGIC = b"SBJA"
VERSION = 1
K_TRIE_LEAF_BIT = 0x80000000
K_SURF_EQ_READING = 0x80000000
K_SURF_EQ_KATAKANA = 0x40000000
CONN_RESOLUTION = 64
CONN_INVALID_BYTE = 255
CONN_INVALID_COST = 30000

# Mozc PosType enum (upstream google/mozc protocol/user_dictionary_storage.proto)
MOZC_POS_ENUM = {
    "NO_POS": 0,
    "NOUN": 1,
    "ABBREVIATION": 2,
    "SUGGESTION_ONLY": 3,
    "PROPER_NOUN": 4,
    "PERSONAL_NAME": 5,
    "FAMILY_NAME": 6,
    "FIRST_NAME": 7,
    "ORGANIZATION_NAME": 8,
    "PLACE_NAME": 9,
    "SA_IRREGULAR_CONJUGATION_NOUN": 10,
    "ADJECTIVE_VERBAL_NOUN": 11,
    "NUMBER": 12,
    "ALPHABET": 13,
    "SYMBOL": 14,
    "EMOTICON": 15,
    "ADVERB": 16,
    "PRENOUN_ADJECTIVAL": 17,
    "CONJUNCTION": 18,
    "INTERJECTION": 19,
    "PREFIX": 20,
    "COUNTER_SUFFIX": 21,
    "GENERIC_SUFFIX": 22,
    "PERSON_NAME_SUFFIX": 23,
    "PLACE_NAME_SUFFIX": 24,
    "WA_GROUP1_VERB": 25,
    "KA_GROUP1_VERB": 26,
    "SA_GROUP1_VERB": 27,
    "TA_GROUP1_VERB": 28,
    "NA_GROUP1_VERB": 29,
    "MA_GROUP1_VERB": 30,
    "RA_GROUP1_VERB": 31,
    "GA_GROUP1_VERB": 32,
    "BA_GROUP1_VERB": 33,
    "HA_GROUP1_VERB": 34,
    "GROUP2_VERB": 35,
    "KURU_GROUP3_VERB": 36,
    "SURU_GROUP3_VERB": 37,
    "ZURU_GROUP3_VERB": 38,
    "RU_GROUP3_VERB": 39,
    "ADJECTIVE": 40,
    "SENTENCE_ENDING_PARTICLE": 41,
    "PUNCTUATION": 42,
    "FREE_STANDING_WORD": 43,
    "SUPPRESSION_WORD": 44,
}

# Bracket pairs whose mobile commit puts the cursor inside (-1 char)
BRACKET_PAIR_VALUES = {
    "「」",
    "『』",
    "（）",
    "()",
    "【】",
    "〔〕",
    "〈〉",
    "《》",
    "［］",
    "[]",
    "｛｝",
    "{}",
    "“”",
    "‘’",
    '""',
    "''",
}


# --- Kana / Character Utilities (exact match with core/src/ja_dict.cpp) ---


def katakana_to_hiragana(s: str) -> str:
    out = []
    for ch in s:
        cp = ord(ch)
        if 0x30A1 <= cp <= 0x30F6:
            out.append(chr(cp - 0x60))
        else:
            out.append(ch)
    return "".join(out)


def hiragana_to_katakana(s: str) -> str:
    out = []
    for ch in s:
        cp = ord(ch)
        if 0x3041 <= cp <= 0x3096:
            out.append(chr(cp + 0x60))
        else:
            out.append(ch)
    return "".join(out)


def char_to_kana_id(ch: str) -> int:
    """Maps a reading character to 1-byte kana ID (1..191), or 0 if unsupported."""
    cp = ord(ch)
    # Fold katakana to hiragana
    if 0x30A1 <= cp <= 0x30F6:
        cp -= 0x60
    if 0x3041 <= cp <= 0x3096:
        return (cp - 0x3041) + 1  # 1..86
    if cp == 0x30FC:
        return 87  # ー
    if cp == 0x30FB:
        return 88  # ・
    if cp == 0x3001:
        return 89  # 、
    if cp == 0x3002:
        return 90  # 。
    if cp == 0x300C:
        return 91  # 「
    if cp == 0x300D:
        return 92  # 」
    if cp == 0x301C:
        return 93  # 〜
    if cp == 0xFF01:
        return 94  # ！
    if cp == 0xFF1F:
        return 95  # ？
    if cp == 0x3005:
        return 96  # 々
    if 0x20 <= cp <= 0x7E:
        if 0x41 <= cp <= 0x5A:
            cp += 32  # lowercase ASCII
        return 97 + (cp - 0x20)  # 97..191
    return 0


def encode_reading(reading: str) -> bytes | None:
    if not reading or len(reading) > 64:
        return None
    buf = bytearray()
    for ch in reading:
        kid = char_to_kana_id(ch)
        if kid == 0:
            return None
        buf.append(kid)
    return bytes(buf)


def has_kanji(s: str) -> bool:
    for ch in s:
        cp = ord(ch)
        if (0x4E00 <= cp <= 0x9FFF) or (0x3400 <= cp <= 0x4DBF) or cp == 0x3005:
            return True
    return False


def is_all_hiragana(s: str) -> bool:
    return bool(s) and all((0x3041 <= ord(c) <= 0x3096) or ord(c) == 0x30FC for c in s)


def is_all_katakana(s: str) -> bool:
    return bool(s) and all((0x30A1 <= ord(c) <= 0x30F6) or ord(c) == 0x30FC for c in s)


# --- Pinned Network Fetching (strictly capped at 35 MB/s) ---


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def fetch_source(key: str, cache_dir: Path, offline: bool) -> Path:
    meta = SOURCES[key]
    dest = cache_dir / meta["filename"]
    dest.parent.mkdir(parents=True, exist_ok=True)
    if dest.is_file() and sha256_file(dest) == meta["sha256"]:
        return dest
    if offline:
        raise RuntimeError(
            f"Missing or invalid cached source in --offline mode: {dest}"
        )
    part = dest.with_suffix(dest.suffix + ".part")
    print(f"Downloading {key} ({meta['desc']})...", file=sys.stderr)
    subprocess.run(
        ["curl", "--limit-rate", "35M", "-fsSL", "-o", str(part), meta["url"]],
        check=True,
    )
    got = sha256_file(part)
    if got != meta["sha256"]:
        part.unlink(missing_ok=True)
        raise RuntimeError(
            f"SHA-256 mismatch for {key}: expected {meta['sha256']}, got {got}"
        )
    part.replace(dest)
    return dest


# --- Mozc Data Parsers ---


def load_id_def(path: Path) -> tuple[list[str], dict[str, int]]:
    features: list[str] = []
    feat_to_id: dict[str, int] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        idx_s, feat = line.split(None, 1)
        idx = int(idx_s)
        assert idx == len(features), f"Non-sequential id.def index {idx}"
        features.append(feat)
        feat_to_id[feat] = idx
    return features, feat_to_id


def compile_boundary_def(
    path: Path, features: list[str]
) -> tuple[list[int], list[int]]:
    def pat_to_re(p: str) -> re.Pattern[str]:
        r = "^" + p.replace("*", "[^,]+")
        if not r.endswith(","):
            r += "(?:,|$)"
        return re.compile(r)

    prefix_rules: list[tuple[re.Pattern[str], int]] = []
    suffix_rules: list[tuple[re.Pattern[str], int]] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split()
        label, pattern, cost = parts[0], parts[1], int(parts[2])
        if label == "PREFIX":
            prefix_rules.append((pat_to_re(pattern), cost))
        elif label == "SUFFIX":
            suffix_rules.append((pat_to_re(pattern), cost))

    prefix_pen: list[int] = []
    suffix_pen: list[int] = []
    for feat in features:
        pp = 0
        for pat, cost in prefix_rules:
            if pat.match(feat):
                pp = cost
                break
        sp = 0
        for pat, cost in suffix_rules:
            if pat.match(feat):
                sp = cost
                break
        prefix_pen.append(pp)
        suffix_pen.append(sp)
    return prefix_pen, suffix_pen


def compile_segmenter_def(
    path: Path, features: list[str]
) -> tuple[list[int], list[int], int, int, bytes]:
    """Compiles segmenter.def into exact equivalence classes + compact bitset."""
    pos_count = len(features)
    rules: list[tuple[set[int] | None, set[int] | None, bool]] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        l_pat, r_pat, res_s = line.split()
        is_bnd = res_s.lower() == "true"
        l_set = None
        if l_pat != "*":
            rx = re.compile(l_pat.replace("*", "[^,]+"))
            l_set = {i for i, f in enumerate(features) if rx.match(f)}
        r_set = None
        if r_pat != "*":
            rx = re.compile(r_pat.replace("*", "[^,]+"))
            r_set = {i for i, f in enumerate(features) if rx.match(f)}
        rules.append((l_set, r_set, is_bnd))

    # Build equivalence classes for rid (left of boundary) and lid (right of boundary)
    # based on which rules each POS ID participates in!
    rid_sig_map: dict[tuple[int, ...], int] = {}
    rid_map = [0] * pos_count
    rid_repr: list[int] = []
    for rid in range(pos_count):
        if rid == 0:
            sig = (-1,)
        else:
            sig = tuple(
                idx
                for idx, (ls, _, _) in enumerate(rules)
                if ls is not None and rid in ls
            )
        cls = rid_sig_map.get(sig)
        if cls is None:
            cls = len(rid_repr)
            rid_sig_map[sig] = cls
            rid_repr.append(rid)
        rid_map[rid] = cls

    lid_sig_map: dict[tuple[int, ...], int] = {}
    lid_map = [0] * pos_count
    lid_repr: list[int] = []
    for lid in range(pos_count):
        if lid == 0:
            sig = (-1,)
        else:
            sig = tuple(
                idx
                for idx, (_, rs, _) in enumerate(rules)
                if rs is not None and lid in rs
            )
        cls = lid_sig_map.get(sig)
        if cls is None:
            cls = len(lid_repr)
            lid_sig_map[sig] = cls
            lid_repr.append(lid)
        lid_map[lid] = cls

    r_classes = len(rid_repr)
    l_classes = len(lid_repr)
    total_bits = r_classes * l_classes
    bits = bytearray((total_bits + 7) // 8)
    for rc, rid in enumerate(rid_repr):
        for lc, lid in enumerate(lid_repr):
            val = True  # default
            if rid == 0 or lid == 0:
                val = True
            else:
                for ls, rs, is_bnd in rules:
                    if (ls is None or rid in ls) and (rs is None or lid in rs):
                        val = is_bnd
                        break
            if val:
                bit_idx = rc * l_classes + lc
                bits[bit_idx >> 3] |= 1 << (bit_idx & 7)

    return rid_map, lid_map, r_classes, l_classes, bytes(bits)


def compile_connection_matrix(path: Path, pos_count: int) -> bytes:
    """Packs 2672x2672 connection matrix as O(1) bitset + 256-bit block rank + 1-byte non-mode."""
    with path.open("r", encoding="utf-8") as f:
        n = int(f.readline().strip())
        assert n == pos_count, f"Connection matrix size {n} != id.def size {pos_count}"
        vals = [int(line) for line in f]
    assert len(vals) == n * n, f"Expected {n * n} connection entries, got {len(vals)}"
    vals[0] = 0  # BOS -> EOS

    words_per_row = (n + 63) // 64
    blocks_per_row = (words_per_row + 3) // 4

    row_modes: list[int] = []
    row_val_starts: list[int] = []
    row_block_ranks: list[int] = []
    bit_words: list[int] = []
    non_mode_vals = bytearray()

    for r in range(n):
        row = vals[r * n : (r + 1) * n]
        # Quantize valid values to resolution 64; pick mode of quantized values so
        # every entry matching the exact row_mode saves a bit!
        cnt = Counter(v for v in row if v < 29000)
        mode_val = cnt.most_common(1)[0][0] if cnt else 0
        mode_q = max(0, min(254, (mode_val + CONN_RESOLUTION // 2) // CONN_RESOLUTION))
        row_modes.append(mode_val)
        row_val_starts.append(len(non_mode_vals))

        row_non_mode = 0
        for b in range(blocks_per_row):
            row_block_ranks.append(row_non_mode)
            w_start = b * 4
            w_end = min(w_start + 4, words_per_row)
            for w in range(w_start, w_end):
                word = 0
                c_start = w * 64
                c_end = min(c_start + 64, n)
                for c in range(c_start, c_end):
                    v = row[c]
                    if v >= 29000:
                        word |= 1 << (c - c_start)
                        non_mode_vals.append(CONN_INVALID_BYTE)
                        row_non_mode += 1
                    elif v != mode_val:
                        q = max(
                            0, min(254, (v + CONN_RESOLUTION // 2) // CONN_RESOLUTION)
                        )
                        if q != mode_q:
                            word |= 1 << (c - c_start)
                            non_mode_vals.append(q)
                            row_non_mode += 1
                bit_words.append(word)

    buf = bytearray()
    buf += struct.pack(
        "<8I",
        n,
        words_per_row,
        blocks_per_row,
        len(non_mode_vals),
        CONN_RESOLUTION,
        0,
        0,
        0,
    )
    buf += struct.pack(f"<{n}h", *row_modes)
    buf += struct.pack(f"<{n}I", *row_val_starts)
    buf += struct.pack(f"<{len(row_block_ranks)}H", *row_block_ranks)
    # Align bit_words to 8 bytes
    while len(buf) % 8 != 0:
        buf.append(0)
    buf += struct.pack(f"<{len(bit_words)}Q", *bit_words)
    buf += non_mode_vals
    return bytes(buf)


def load_user_pos_def(
    path: Path, features: list[str]
) -> list[tuple[int, int, int, int]]:
    """Returns sorted list of (posType, lid, rid, cost)."""

    # Find canonical POS ID for each user_pos.def feature pattern
    def find_pos_id(pattern: str) -> int:
        # Replace <cform> with 基本形 if present
        pat_s = pattern.replace("<cform>", "基本形")
        # Exact match first
        for i, f in enumerate(features):
            if f == pat_s:
                return i
        # Prefix match on non-* parts
        parts = pat_s.split(",")
        for i, f in enumerate(features):
            fp = f.split(",")
            if len(fp) >= len(parts) and all(
                parts[k] == "*" or fp[k] == parts[k] for k in range(len(parts))
            ):
                return i
        # Fallback: first 2 fields
        prefix2 = ",".join(parts[:2])
        for i, f in enumerate(features):
            if f.startswith(prefix2):
                return i
        # Fallback: 名詞,一般
        for i, f in enumerate(features):
            if f.startswith("名詞,一般,"):
                return i
        return 1

    out: list[tuple[int, int, int, int]] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        cols = line.split("\t")
        if len(cols) < 5:
            continue
        enum_name = cols[1].strip()
        if enum_name not in MOZC_POS_ENUM:
            continue
        pos_id = find_pos_id(cols[3].strip())
        cost = int(cols[4].strip())
        if cost == 0:
            cost = 5000
        out.append((MOZC_POS_ENUM[enum_name], pos_id, pos_id, cost))
    out.sort()
    return out


# --- Sudachi POS -> Mozc id.def Mapper ---


def build_sudachi_pos_mapper(features: list[str]) -> dict[tuple[str, ...], int]:
    """Builds a fast lookup from Sudachi 6-field POS tuples to Mozc id.def IDs."""

    def first_matching(prefix: str) -> int:
        for i, f in enumerate(features):
            if f.startswith(prefix):
                return i
        return 1

    canonical = {
        "noun_general": first_matching("名詞,一般,*,*,*,*"),
        "noun_sahen": first_matching("名詞,サ変接続,*,*,*,*"),
        "noun_adjectival": first_matching("名詞,形容動詞語幹,*,*,*,*"),
        "noun_adverbial": first_matching("名詞,副詞可能,*,*,*,*"),
        "noun_proper": first_matching("名詞,固有名詞,一般,*,*,*"),
        "noun_person": first_matching("名詞,固有名詞,人名,一般,*,*"),
        "noun_family": first_matching("名詞,固有名詞,人名,姓,*,*"),
        "noun_given": first_matching("名詞,固有名詞,人名,名,*,*"),
        "noun_place": first_matching("名詞,固有名詞,地域,一般,*,*"),
        "noun_org": first_matching("名詞,固有名詞,組織,*,*,*"),
        "noun_num": first_matching("名詞,数,*,*,*,*"),
        "noun_pronoun": first_matching("名詞,代名詞,一般,*,*,*"),
        "noun_suffix": first_matching("名詞,接尾,一般,*,*,*"),
        "noun_counter": first_matching("名詞,接尾,助数詞,*,*,*"),
        "adverb": first_matching("副詞,一般,*,*,*,*"),
        "conj": first_matching("接続詞,*,*,*,*,*"),
        "interj": first_matching("感動詞,*,*,*,*,*"),
        "rentaishi": first_matching("連体詞,*,*,*,*,*"),
        "prefix": first_matching("接頭詞,名詞接続,*,*,*,*"),
        "symbol": first_matching("記号,一般,*,*,*,*"),
        "verb_ichidan": first_matching("動詞,自立,*,*,一段,基本形"),
        "adj_i": first_matching("形容詞,自立,*,*,形容詞・アウオ段,基本形"),
    }
    return canonical


def map_sudachi_pos(pos6: list[str], canon: dict[str, int]) -> int | None:
    """Maps a SudachiDict 6-tuple POS to a Mozc id.def POS ID, or None to skip."""
    p0 = pos6[0] if len(pos6) > 0 else ""
    p1 = pos6[1] if len(pos6) > 1 else ""
    p2 = pos6[2] if len(pos6) > 2 else ""
    p3 = pos6[3] if len(pos6) > 3 else ""

    if p0 == "名詞":
        if p1 == "固有名詞":
            if p2 == "人名":
                if p3 == "姓":
                    return canon["noun_family"]
                if p3 == "名":
                    return canon["noun_given"]
                return canon["noun_person"]
            if p2 == "地名":
                return canon["noun_place"]
            if p2 == "組織":
                return canon["noun_org"]
            return canon["noun_proper"]
        if p1 == "普通名詞":
            if "サ変" in p2:
                return canon["noun_sahen"]
            if "形状詞" in p2:
                return canon["noun_adjectival"]
            if "副詞可能" in p2:
                return canon["noun_adverbial"]
            if "助数詞" in p2:
                return canon["noun_counter"]
            return canon["noun_general"]
        if p1 == "数詞":
            return canon["noun_num"]
        return canon["noun_general"]
    if p0 == "代名詞":
        return canon["noun_pronoun"]
    if p0 == "形状詞":
        return canon["noun_adjectival"]
    if p0 == "副詞":
        return canon["adverb"]
    if p0 == "接続詞":
        return canon["conj"]
    if p0 == "感動詞":
        return canon["interj"]
    if p0 == "連体詞":
        return canon["rentaishi"]
    if p0 == "接頭辞":
        return canon["prefix"]
    if p0 == "接尾辞":
        return canon["noun_suffix"]
    if p0 == "記号":
        return canon["symbol"]
    # Verbs/adjectives/particles/auxiliaries: Mozc OSS already has complete conjugated
    # paradigms with exact 2,672-ID transition costs; avoid importing uninflected lemmas
    # from Sudachi with mismatched conjugation POS IDs.
    return None


# --- JMdict Loader ---


def load_jmdict(
    zip_path: Path,
) -> tuple[set[tuple[str, str]], set[tuple[str, str]], list[tuple[str, str, bool]]]:
    """Loads JMdict JSON.

    Returns:
      - common_pairs: {(reading_hira, surface)} marked common=True
      - uk_kanji_pairs: {(reading_hira, kanji_surface)} where ALL senses are 'uk' (usually kana)
      - extra_entries: list of (reading_hira, surface, is_common) for supplementary coverage
    """
    with zipfile.ZipFile(zip_path) as zf:
        name = zf.namelist()[0]
        data = json.loads(zf.read(name))

    common_pairs: set[tuple[str, str]] = set()
    uk_kanji_pairs: set[tuple[str, str]] = set()
    extra_entries: list[tuple[str, str, bool]] = []

    for word in data.get("words", []):
        kanji_list = word.get("kanji", [])
        kana_list = word.get("kana", [])
        senses = word.get("sense", [])
        # A word is strongly "usually written in kana alone" if its first sense (or all senses) has "uk"
        is_uk = bool(senses) and all("uk" in s.get("misc", []) for s in senses)
        first_uk = bool(senses) and ("uk" in senses[0].get("misc", []))

        for k in kana_list:
            r_raw = k.get("text", "")
            r_hira = katakana_to_hiragana(r_raw)
            if not encode_reading(r_hira):
                continue
            r_common = bool(k.get("common", False))
            applies = set(k.get("appliesToKanji", ["*"]))
            if r_common:
                common_pairs.add((r_hira, r_raw))
                if r_raw != r_hira:
                    extra_entries.append((r_hira, r_raw, True))
                elif is_uk or first_uk:
                    extra_entries.append((r_hira, r_hira, True))
            for kj in kanji_list:
                surf = kj.get("text", "")
                if not surf:
                    continue
                if "*" not in applies and surf not in applies:
                    continue
                k_common = bool(kj.get("common", False)) and r_common
                if k_common:
                    common_pairs.add((r_hira, surf))
                if (is_uk or first_uk) and has_kanji(surf):
                    uk_kanji_pairs.add((r_hira, surf))
                if k_common:
                    extra_entries.append((r_hira, surf, True))

    return common_pairs, uk_kanji_pairs, extra_entries


# --- SudachiDict Loader ---


def is_pure_ascii_alpha(s: str) -> bool:
    return bool(s) and all(("a" <= c <= "z") or ("A" <= c <= "Z") for c in s)


def is_ascii_digits(s: str) -> bool:
    return bool(s) and all("0" <= c <= "9" for c in s)


def load_sudachi_entries(
    zip_paths: list[Path],
    canon_pos: dict[str, int],
    existing_pairs: set[tuple[str, str]],
    corpus_pair: dict[tuple[str, str], int],
    corpus_surf: dict[str, int],
    max_additions: int = 80000,
) -> list[tuple[str, int, int, int, str]]:
    """Extracts high-value modern words from SudachiDict Apache-2.0 CSVs not in Mozc OSS."""
    candidates: dict[tuple[str, str, int], int] = {}
    for zp in zip_paths:
        with zipfile.ZipFile(zp) as zf:
            csv_name = zf.namelist()[0]
            with zf.open(csv_name) as raw:
                reader = csv.reader(io.TextIOWrapper(raw, encoding="utf-8"))
                for row in reader:
                    if len(row) < 13:
                        continue
                    # Skip Sudachi non-word / split-unit rows (left_id == -1 or right_id == -1).
                    if row[1] == "-1" or row[2] == "-1":
                        continue
                    surface = row[0]
                    try:
                        scost = int(row[3])
                    except ValueError:
                        continue
                    pos6 = row[5:11]
                    reading_kata = row[11]
                    if not surface or not reading_kata or reading_kata == "*":
                        continue
                    if len(surface) > 24 or len(reading_kata) > 32:
                        continue
                    # Skip noisy entries with whitespace or control chars
                    if any(ord(c) < 0x21 for c in surface):
                        continue
                    reading = katakana_to_hiragana(reading_kata)
                    if not encode_reading(reading):
                        continue
                    if (reading, surface) in existing_pairs:
                        continue
                    pos_id = map_sudachi_pos(pos6, canon_pos)
                    if pos_id is None:
                        continue
                    ccnt = corpus_pair.get((reading, surface), 0)
                    # Filter obscure entries unless attested under the same reading in our modern Japanese corpus.
                    if scost > 9500 and ccnt < 3:
                        continue
                    # Calibrate Sudachi cost (~3000..9500) onto Mozc noun scale (~4200..8200),
                    # boosted when well-attested in modern Japanese train-split counts.
                    mozc_cost = max(4800, min(8200, int(round(4500 + scost * 0.38))))
                    if ccnt >= 15 and not is_pure_ascii_alpha(surface):
                        boost = int(min(1800, 260.0 * math.log(1.0 + ccnt / 15.0)))
                        mozc_cost = max(3400, mozc_cost - boost)
                    elif len(pos6) > 1 and pos6[1] == "固有名詞" and ccnt < 15:
                        mozc_cost = min(9500, max(mozc_cost + 900, 7400))
                    if is_pure_ascii_alpha(surface):
                        mozc_cost = min(12000, mozc_cost + 1800)
                    key = (reading, surface, pos_id)
                    prev = candidates.get(key)
                    if prev is None or mozc_cost < prev:
                        candidates[key] = mozc_cost

    # Sort deterministically prioritizing corpus-attested modern words, then lower cost.
    def sudachi_rank(
        item: tuple[tuple[str, str, int], int],
    ) -> tuple[int, str, str, int]:
        (reading, surface, pos_id), cost = item
        ccnt = corpus_pair.get((reading, surface), 0)
        adj = cost - (2000 if ccnt >= 3 else 0)
        return (adj, reading, surface, pos_id)

    ranked = sorted(candidates.items(), key=sudachi_rank)
    out: list[tuple[str, int, int, int, str]] = []
    for (reading, surface, pos_id), cost in ranked[:max_additions]:
        out.append((reading, pos_id, pos_id, cost, surface))
    return out


# --- Optional Corpus Counts (--corpus-counts) ---


def load_corpus_counts(
    path: Path | None,
) -> tuple[dict[tuple[str, str], int], dict[str, int], dict[tuple[str, str], int]]:
    """Loads optional train-split counts TSV.

    Supported line formats:
      U<TAB>surface<TAB>count
      U<TAB>reading<TAB>surface<TAB>count
      B<TAB>prev_surface<TAB>next_surface<TAB>count
    """
    uni_pair: dict[tuple[str, str], int] = defaultdict(int)
    uni_surf: dict[str, int] = defaultdict(int)
    bi_surf: dict[tuple[str, str], int] = defaultdict(int)
    if path is None or not path.is_file():
        return uni_pair, uni_surf, bi_surf
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        tag = parts[0]
        if tag == "U" and len(parts) == 3:
            uni_surf[parts[1]] += int(parts[2])
        elif tag == "U" and len(parts) >= 4:
            uni_pair[(parts[1], parts[2])] += int(parts[3])
            uni_surf[parts[2]] += int(parts[3])
        elif tag == "B" and len(parts) >= 4:
            bi_surf[(parts[1], parts[2])] += int(parts[3])
    return uni_pair, uni_surf, bi_surf


# --- Auxiliary Section Builders ---


class StringPool:
    def __init__(self) -> None:
        self._buf = bytearray()
        self._off: dict[bytes, int] = {}

    def intern(self, s: str) -> tuple[int, int]:
        b = s.encode("utf-8")
        if not b:
            return 0, 0
        off = self._off.get(b)
        if off is None:
            off = len(self._buf)
            self._off[b] = off
            self._buf += b
        return off, len(b)

    def bytes(self) -> bytes:
        return bytes(self._buf)


def build_roma_section(mozc_data: Path) -> bytes:
    desktop_path = mozc_data / "preedit" / "romanji-hiragana.tsv"
    mobile_path = mozc_data / "preedit" / "qwerty_mobile-hiragana.tsv"

    mobile_inputs: set[str] = set()
    for line in mobile_path.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if parts[0]:
            mobile_inputs.add(parts[0])

    rules: list[tuple[str, str, str, int]] = []
    for line in desktop_path.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        inp = parts[0]
        out = parts[1] if len(parts) > 1 else ""
        nxt = parts[2] if len(parts) > 2 else ""
        if not inp:
            continue
        flags = 0 if inp in mobile_inputs else 1  # bit 0 = desktopOnly
        rules.append((inp, out, nxt, flags))
    rules.sort(key=lambda x: x[0])

    pool = StringPool()
    recs = bytearray()
    for inp, out, nxt, flags in rules:
        ioff, ilen = pool.intern(inp)
        ooff, olen = pool.intern(out)
        noff, nlen = pool.intern(nxt)
        recs += struct.pack("<3I4B", ioff, ooff, noff, ilen, olen, nlen, flags)

    pbytes = pool.bytes()
    header = struct.pack("<4I", len(rules), len(pbytes), 0, 0)
    return header + bytes(recs) + pbytes


def build_sufx_section(mozc_data: Path) -> bytes:
    path = mozc_data / "dictionary_oss" / "suffix.txt"
    items: list[tuple[int, str, str, int, int]] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) < 5:
            continue
        reading, lid, rid, cost, surf = (
            parts[0],
            int(parts[1]),
            int(parts[2]),
            int(parts[3]),
            parts[4],
        )
        items.append((cost, reading, surf, lid, rid))
    items.sort(key=lambda x: (x[0], x[1], x[2], x[3], x[4]))

    pool = StringPool()
    recs = bytearray()
    for cost, reading, surf, lid, rid in items:
        roff, rlen = pool.intern(reading)
        soff, slen = pool.intern(surf)
        recs += struct.pack("<2I4HhH", roff, soff, rlen, slen, lid, rid, cost, 0)

    pbytes = pool.bytes()
    return struct.pack("<4I", len(items), len(pbytes), 0, 0) + bytes(recs) + pbytes


def build_rcor_section(mozc_data: Path) -> bytes:
    path = mozc_data / "dictionary_oss" / "reading_correction.tsv"
    items: list[tuple[str, str, str]] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) < 3:
            continue
        word, err_r, corr_r = parts[0].strip(), parts[1].strip(), parts[2].strip()
        if word and err_r and corr_r:
            items.append((err_r, corr_r, word))
    items.sort()

    pool = StringPool()
    recs = bytearray()
    for err_r, corr_r, word in items:
        eoff, elen = pool.intern(err_r)
        coff, clen = pool.intern(corr_r)
        woff, wlen = pool.intern(word)
        recs += struct.pack("<3I4H", eoff, coff, woff, elen, clen, wlen, 0)

    pbytes = pool.bytes()
    return struct.pack("<4I", len(items), len(pbytes), 0, 0) + bytes(recs) + pbytes


def build_sknj_section(mozc_data: Path) -> bytes:
    sk_path = mozc_data / "single_kanji" / "single_kanji.tsv"
    vr_path = mozc_data / "single_kanji" / "variant_rule.txt"

    readings: list[tuple[str, str]] = []
    for line in sk_path.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) >= 2 and parts[0] and parts[1]:
            readings.append((parts[0], parts[1]))
    readings.sort(key=lambda x: x[0])

    variants: dict[str, str] = {}
    cur_type = ""
    for line in vr_path.read_text(encoding="utf-8").splitlines():
        s = line.strip()
        if not s:
            cur_type = ""
            continue
        if s.startswith("#"):
            continue
        if "\t" not in s:
            cur_type = s
        elif cur_type:
            parts = s.split("\t")
            if len(parts) >= 2 and parts[0] and parts[1]:
                variants.setdefault(parts[0], f"{parts[1]}の{cur_type}")
    var_list = sorted(variants.items())

    pool = StringPool()
    r_recs = bytearray()
    for r, chars in readings:
        roff, rlen = pool.intern(r)
        coff, clen = pool.intern(chars)
        r_recs += struct.pack("<2I2H", roff, coff, rlen, clen)
    v_recs = bytearray()
    for tgt, desc in var_list:
        toff, tlen = pool.intern(tgt)
        doff, dlen = pool.intern(desc)
        v_recs += struct.pack("<2I2H", toff, doff, tlen, dlen)

    pbytes = pool.bytes()
    return (
        struct.pack("<4I", len(readings), len(var_list), len(pbytes), 0)
        + bytes(r_recs)
        + bytes(v_recs)
        + pbytes
    )


def build_symb_section(mozc_data: Path, cldr_emoji_path: Path) -> bytes:
    entries: list[
        tuple[str, int, int, str, str, int]
    ] = []  # (reading, kind, order, val, desc, cursorOff)
    seen: set[tuple[str, str]] = set()
    order = 0

    def add_sym(reading: str, val: str, desc: str, kind: int) -> None:
        nonlocal order
        reading = reading.strip()
        val = val.strip()
        if not reading or not val:
            return
        if (reading, val) in seen:
            return
        seen.add((reading, val))
        coff = -1 if val in BRACKET_PAIR_VALUES else 0
        entries.append((reading, kind, order, val, desc.strip(), coff))
        order += 1

    # 1. Mozc symbol.tsv (BSD-3-Clause)
    sym_path = mozc_data / "symbol" / "symbol.tsv"
    for i, line in enumerate(sym_path.read_text(encoding="utf-8").splitlines()):
        if i == 0 or not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) < 3:
            continue
        val = parts[1]
        desc = parts[3] if len(parts) > 3 else ""
        for r in parts[2].split():
            add_sym(katakana_to_hiragana(r), val, desc, 0)

    # 2. Mozc emoticon.tsv (BSD-3-Clause)
    emo_path = mozc_data / "emoticon" / "emoticon.tsv"
    for i, line in enumerate(emo_path.read_text(encoding="utf-8").splitlines()):
        if i == 0 or not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) < 2:
            continue
        val = parts[0]
        for r in parts[1].split():
            add_sym(katakana_to_hiragana(r), val, "顔文字", 1)

    # 3. Mozc emoji_data.tsv (BSD-3-Clause + Unicode)
    mozc_emoji = mozc_data / "emoji" / "emoji_data.tsv"
    if mozc_emoji.is_file():
        for line in mozc_emoji.read_text(encoding="utf-8").splitlines():
            if not line or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) < 3:
                continue
            val = parts[1]
            desc = parts[4] if len(parts) > 4 and parts[4] else "絵文字"
            for r in parts[2].split():
                add_sym(katakana_to_hiragana(r), val, desc, 2)

    # 4. Unicode CLDR Japanese annotations from android/app/src/main/assets/emoji/emoji.txt (Unicode-3.0)
    if cldr_emoji_path.is_file():
        for line in cldr_emoji_path.read_text(encoding="utf-8").splitlines():
            if not line or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) < 4:
                continue
            val = parts[0]
            ja_name = parts[3]
            ja_kws = parts[7].split("|") if len(parts) > 7 and parts[7] else []
            for kw in [ja_name, *ja_kws]:
                kw = kw.strip()
                if not kw:
                    continue
                hira = katakana_to_hiragana(kw)
                if is_all_hiragana(hira):
                    add_sym(hira, val, ja_name or "絵文字", 2)

    entries.sort(key=lambda x: (x[0], x[1], x[2]))
    pool = StringPool()
    recs = bytearray()
    for reading, kind, _ord, val, desc, coff in entries:
        roff, rlen = pool.intern(reading)
        voff, vlen = pool.intern(val)
        doff, dlen = pool.intern(desc)
        recs += struct.pack("<3I3HBb", roff, voff, doff, rlen, vlen, dlen, kind, coff)

    pbytes = pool.bytes()
    return struct.pack("<4I", len(entries), len(pbytes), 0, 0) + bytes(recs) + pbytes


# --- Trie + Entry Packing ---


def build_trie_and_postings(
    postings_by_key: dict[bytes, list[int]],
) -> tuple[bytes, bytes, int, int, int]:
    """Builds compact sorted-edge byte trie + leaf-packed postings array."""
    # Node format: [children: dict[int, int], postings: list[int]]
    nodes_children: list[dict[int, int]] = [{}]
    nodes_posts: list[list[int]] = [[]]

    for key in sorted(postings_by_key.keys()):
        cur = 0
        for b in key:
            nxt = nodes_children[cur].get(b)
            if nxt is None:
                nxt = len(nodes_children)
                nodes_children[cur][b] = nxt
                nodes_children.append({})
                nodes_posts.append([])
            cur = nxt
        nodes_posts[cur] = postings_by_key[key]

    # Pack direct single-posting leaves (0 children and 1 posting) into parent edgeTarget
    is_direct_leaf = [
        (i != 0 and not nodes_children[i] and len(nodes_posts[i]) == 1)
        for i in range(len(nodes_children))
    ]
    old_to_new: list[int] = [-1] * len(nodes_children)
    kept_nodes: list[int] = []
    for i in range(len(nodes_children)):
        if not is_direct_leaf[i]:
            old_to_new[i] = len(kept_nodes)
            kept_nodes.append(i)

    trie_nodes = bytearray()
    edge_targets: list[int] = []
    edge_keys = bytearray()
    postings_arr: list[int] = []

    for old_idx in kept_nodes:
        child_start = len(edge_targets)
        children = nodes_children[old_idx]
        for k in sorted(children.keys()):
            c_old = children[k]
            if is_direct_leaf[c_old]:
                eid = nodes_posts[c_old][0]
                assert (eid & K_TRIE_LEAF_BIT) == 0
                edge_targets.append(K_TRIE_LEAF_BIT | eid)
            else:
                edge_targets.append(old_to_new[c_old])
            edge_keys.append(k)
        child_count = len(children)

        post_start = len(postings_arr)
        posts = nodes_posts[old_idx]
        postings_arr.extend(posts)
        post_count = len(posts)
        assert child_count <= 0xFFFF and post_count <= 0xFFFF

        trie_nodes += struct.pack(
            "<2I2H", child_start, post_start, child_count, post_count
        )

    node_count = len(kept_nodes)
    edge_count = len(edge_targets)
    trie_buf = bytearray()
    trie_buf += struct.pack("<4I", node_count, edge_count, 0, 0)
    trie_buf += trie_nodes
    trie_buf += struct.pack(f"<{edge_count}I", *edge_targets)
    trie_buf += edge_keys

    post_buf = struct.pack(f"<{len(postings_arr)}I", *postings_arr)
    return bytes(trie_buf), post_buf, node_count, edge_count, len(postings_arr)


def pack_ja_dict(sections: list[tuple[str, bytes, int]]) -> bytes:
    """Packs SBJA v1 file with 8-byte aligned sections and IEEE CRC-32."""
    header_size = 24
    table_size = 16 * len(sections)
    cur = header_size + table_size
    if cur % 8:
        cur += 8 - (cur % 8)

    descs = bytearray()
    payload = bytearray()
    for tag, data, count in sections:
        assert len(tag) == 4
        if cur % 8:
            pad = 8 - (cur % 8)
            payload += b"\x00" * pad
            cur += pad
        descs += struct.pack("<4s3I", tag.encode("ascii"), cur, len(data), count)
        payload += data
        cur += len(data)

    # Pad between table and first section
    table_pad = b"\x00" * ((8 - ((header_size + table_size) % 8)) % 8)
    total_size = header_size + table_size + len(table_pad) + len(payload)
    assert total_size == cur

    # Compute IEEE CRC-32 with crc32 field zeroed
    header_zero = struct.pack("<4s5I", MAGIC, VERSION, 0, total_size, 0, len(sections))
    buf = bytearray(header_zero)
    buf += descs
    buf += table_pad
    buf += payload
    crc = zlib.crc32(buf) & 0xFFFFFFFF
    struct.pack_into("<I", buf, 16, crc)
    return bytes(buf)


# --- Main Build Pipeline ---


def default_cache_dir() -> Path:
    t3_cache = Path("/home/tony/t3-apps/SebType/scratch/cache")
    if t3_cache.parent.exists():
        return t3_cache / "japanese"
    return Path.home() / "scratch" / "SebType" / "cache" / "japanese"


def write_manifests(
    out_dir: Path,
    mozc_data: Path,
    sudachi_legal_path: Path,
    corpus_counts: Path | None,
    stats: dict,
) -> None:
    sources_info = []
    for key, meta in sorted(SOURCES.items()):
        sources_info.append(
            {
                "name": key,
                "description": meta["desc"],
                "license": meta["license"],
                "url": meta["url"],
                "sha256": meta["sha256"],
            }
        )
    sources_info.append(
        {
            "name": "mozc_oss_data",
            "description": (
                "Mozc OSS dictionary/POS/connection/rules/preedit/symbol/emoticon/single_kanji/emoji "
                f"from {mozc_data.relative_to(ROOT) if mozc_data.is_relative_to(ROOT) else mozc_data}"
            ),
            "license": "BSD-3-Clause + NAIST IPAdic/ICOT + Okinawa Dictionary (PD)",
            "url": "https://github.com/google/mozc",
        }
    )
    sources_info.append(
        {
            "name": "unicode_cldr_emoji",
            "description": "Unicode CLDR Japanese emoji annotations (android/app/src/main/assets/emoji/emoji.txt)",
            "license": "Unicode-3.0",
            "url": "https://github.com/unicode-org/cldr-json",
        }
    )
    if corpus_counts is not None:
        sources_info.append(
            {
                "name": "corpus_counts",
                "description": f"SebType open Japanese train-split counts ({corpus_counts.name})",
                "license": "CC BY-SA 4.0",
                "sha256": sha256_file(corpus_counts),
            }
        )

    lines = [
        "SebType Japanese Binary Dictionary (ja.dict, SBJA v1)",
        "Compiled Output License: CC BY-SA 4.0 (zero GPL/AGPL/NC sources)",
        "",
        "Compiled from the following openly licensed sources:",
        "",
    ]
    for s in sources_info:
        lines.append(f"- {s['name']}: {s['description']}")
        lines.append(f"  License: {s['license']}")
        if "url" in s:
            lines.append(f"  URL: {s['url']}")
        if "sha256" in s:
            lines.append(f"  SHA-256: {s['sha256']}")

    apache_license = ROOT / "LICENSE-SebType"
    unicode_license = (
        ROOT / "android" / "app" / "src" / "main" / "assets" / "emoji" / "LICENSE.txt"
    )
    mozc_license = mozc_data.parent.parent / "LICENSE"
    for label, p in (
        ("SudachiDict LEGAL", sudachi_legal_path),
        ("Apache-2.0 LICENSE-SebType", apache_license),
        ("Unicode LICENSE.txt", unicode_license),
        ("Mozc/NAIST/ICOT LICENSE", mozc_license),
    ):
        if not p.is_file():
            raise RuntimeError(
                f"Required upstream license file ({label}) not found at {p}"
            )

    lines += [
        "",
        "========================================================================",
        "UPSTREAM COPYRIGHT NOTICES AND LICENSE TERMS",
        "========================================================================",
        "",
        "--- WorksApplications SudachiDict LEGAL Notice (Apache-2.0, UniDic, NEologd) ---",
        sudachi_legal_path.read_text(encoding="utf-8").rstrip(),
        "",
        "--- Apache License, Version 2.0 (applies to SudachiDict) ---",
        apache_license.read_text(encoding="utf-8").rstrip(),
        "",
        "--- EDRDG JMdict (CC BY-SA 4.0) ---",
        "This dictionary uses the JMdict dictionary files, the property of the Electronic",
        "Dictionary Research and Development Group (EDRDG), used in conformance with the",
        "Group's licence (Creative Commons Attribution-ShareAlike 4.0 International,",
        "https://creativecommons.org/licenses/by-sa/4.0/).",
        "",
        "--- Unicode CLDR Emoji Annotations (Unicode-3.0) ---",
        unicode_license.read_text(encoding="utf-8").rstrip(),
        "",
        "--- Mozc OSS, NAIST IPAdic, ICOT Free Software & Okinawa Dictionary ---",
        mozc_license.read_text(encoding="utf-8").rstrip(),
    ]

    (out_dir / "LICENSE").write_text("\n".join(lines) + "\n", encoding="utf-8")

    src_lines = [
        "SebType Japanese Binary Lexicon (ja.dict, SBJA v1) — Source Manifest",
        "====================================================================",
        "",
        "Output license: CC BY-SA 4.0 (0% GPL).",
        "Build script license: Apache-2.0.",
        "",
        "Pinned upstream sources:",
    ]
    for s in sources_info:
        src_lines.append(f"- {s['name']}: {s['description']}")
        src_lines.append(f"  License: {s['license']}")
        if "url" in s:
            src_lines.append(f"  URL:     {s['url']}")
        if "sha256" in s:
            src_lines.append(f"  SHA-256: {s['sha256']}")
    src_lines += [
        "",
        "Build summary:",
        f"  file_bytes: {stats['file_bytes']}",
        f"  file_mb: {stats['file_mb']}",
        f"  sha256: {stats['sha256']}",
        f"  entries: {stats['entries']}",
        f"  entries_eq_reading: {stats['entries_eq_reading']}",
        f"  entries_eq_katakana: {stats['entries_eq_katakana']}",
        f"  unique_readings: {stats['unique_readings']}",
        f"  trie_nodes: {stats['trie_nodes']}",
        f"  trie_edges: {stats['trie_edges']}",
        f"  postings: {stats['postings']}",
        f"  pos_count: {stats['pos_count']}",
        f"  bigrams: {stats['bigrams']}",
        f"  sudachi_added: {stats['sudachi_added']}",
        f"  jmdict_added: {stats['jmdict_added']}",
    ]
    (out_dir / "SOURCE.txt").write_text("\n".join(src_lines) + "\n", encoding="utf-8")


def build(args: argparse.Namespace) -> None:
    out_dir = Path(args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    cache_dir = Path(args.cache).resolve()
    if not args.mozc_data:
        raise SystemExit(
            "error: --mozc-data <path/to/google-mozc/src/data> is required when rebuilding ja.dict "
            "(upstream google/mozc 3.35.6354, commit 0136c35782536cb43d710575c311cd4185982738)"
        )
    mozc_data = Path(args.mozc_data).resolve()
    if not (mozc_data / "dictionary_oss" / "id.def").is_file():
        raise SystemExit(
            f"error: --mozc-data {mozc_data} is missing dictionary_oss/id.def "
            "(pass src/data from upstream google/mozc 3.35.6354, commit 0136c35782536cb43d710575c311cd4185982738)"
        )
    cldr_emoji = (
        ROOT / "android" / "app" / "src" / "main" / "assets" / "emoji" / "emoji.txt"
    )

    # 1. Fetch pinned external sources (SudachiDict Apache-2.0, JMdict CC BY-SA 4.0)
    fetched = {k: fetch_source(k, cache_dir, args.offline) for k in SOURCES}

    # 2. Load Mozc POS & rules
    features, _feat_to_id = load_id_def(mozc_data / "dictionary_oss" / "id.def")
    pos_count = len(features)
    print(f"Loaded {pos_count} POS IDs from id.def", file=sys.stderr)

    prefix_pen, suffix_pen = compile_boundary_def(
        mozc_data / "rules" / "boundary.def", features
    )
    seg_rid_map, seg_lid_map, seg_rc, seg_lc, seg_bits = compile_segmenter_def(
        mozc_data / "rules" / "segmenter.def", features
    )
    conn_bytes = compile_connection_matrix(
        mozc_data / "dictionary_oss" / "connection_single_column.txt", pos_count
    )
    user_pos_entries = load_user_pos_def(mozc_data / "rules" / "user_pos.def", features)

    # 3. Load JMdict signals ('common' and 'uk' usually-kana)
    jmdict_common, jmdict_uk_kanji, jmdict_extras = load_jmdict(fetched["jmdict"])
    print(
        f"Loaded JMdict: {len(jmdict_common)} common pairs, {len(jmdict_uk_kanji)} uk-kanji pairs",
        file=sys.stderr,
    )

    # 4. Load optional corpus counts and precompute per-reading totals for relative-share blending
    corpus_pair, corpus_surf, corpus_bi = load_corpus_counts(
        Path(args.corpus_counts) if args.corpus_counts else None
    )
    reading_total: dict[str, int] = defaultdict(int)
    reading_top2: dict[str, list[int]] = defaultdict(list)
    for (r, _s), cnt in corpus_pair.items():
        reading_total[r] += cnt
        t2 = reading_top2[r]
        if len(t2) < 2:
            t2.append(cnt)
            if len(t2) == 2 and t2[1] > t2[0]:
                t2[0], t2[1] = t2[1], t2[0]
        elif cnt > t2[0]:
            t2[1], t2[0] = t2[0], cnt
        elif cnt > t2[1]:
            t2[1] = cnt
    reading_second_share: dict[str, float] = {
        r: (t2[1] / reading_total[r])
        for r, t2 in reading_top2.items()
        if len(t2) >= 2 and reading_total[r] > 0
    }

    # 5. Load Mozc OSS dictionary00..09.txt + partition into always-keep grammar vs ranked lexicon
    # Always keep function words, auxiliaries, particles, suffixes, prefixes, pronouns, adverbs,
    # conjunctions, interjections, adnominals, numbers, symbols, and non-independent verbs/adjs.
    always_keep_prefixes = (
        "助詞,",
        "助動詞,",
        "接続詞,",
        "感動詞,",
        "連体詞,",
        "接頭詞,",
        "フィラー,",
        "記号,",
        "その他,",
        "名詞,接尾,",
        "名詞,代名詞,",
        "名詞,非自立,",
        "名詞,数,",
        "動詞,非自立,",
        "形容詞,非自立,",
        "副詞,",
    )
    is_always_keep_pos = [
        any(feat.startswith(p) for p in always_keep_prefixes) for feat in features
    ]

    # Deduplicate by (reading, surf, lid, rid) keeping lowest cost
    always_entries: dict[tuple[str, str, int, int], int] = {}
    ranked_entries: dict[tuple[str, str, int, int], int] = {}
    existing_pairs: set[tuple[str, str]] = set()

    for i in range(10):
        dpath = mozc_data / "dictionary_oss" / f"dictionary0{i}.txt"
        with dpath.open("r", encoding="utf-8") as f:
            for line in f:
                parts = line.rstrip("\n").split("\t")
                if len(parts) < 5:
                    continue
                reading, lid_s, rid_s, cost_s, surf = (
                    parts[0],
                    parts[1],
                    parts[2],
                    parts[3],
                    parts[4],
                )
                lid = int(lid_s)
                rid = int(rid_s)
                cost = int(cost_s)
                if lid >= pos_count or rid >= pos_count:
                    continue
                if not encode_reading(reading) or not surf:
                    continue
                existing_pairs.add((reading, surf))

                is_always = is_always_keep_pos[lid] or is_always_keep_pos[rid]

                # Penalize pure-ASCII English words and raw Arabic digits under hiragana readings so
                # mid-sentence loanwords/names aren't corrupted ("seaグラス", "sundayれー寝具", "23つ", "5ーま").
                if is_all_hiragana(reading):
                    if is_pure_ascii_alpha(surf):
                        cost = min(15000, cost + 1800)
                    elif is_ascii_digits(surf) and features[lid].startswith(
                        "名詞,数,アラビア数字"
                    ):
                        cost = min(15000, cost + 2200)

                # Apply gentle JMdict 'uk' (usually kana) prior calibration:
                # slightly demote rare kanji forms of uk words so hiragana-stay is natural.
                if (reading, surf) in jmdict_uk_kanji and (
                    reading,
                    surf,
                ) not in jmdict_common:
                    cost = min(15000, cost + 900)
                elif (reading, surf) in jmdict_common:
                    cost = max(0, cost - 120)

                # Reading-conditioned corpus blending on content nouns/katakana only
                # (never perturb Mozc's grammatical function words, verbs, adjectives, adverbs, or hiragana-stay!).
                is_noun_or_kata = features[lid].startswith(
                    (
                        "名詞,一般,",
                        "名詞,固有名詞,",
                        "名詞,サ変接続,",
                        "名詞,形容動詞語幹,",
                    )
                ) or is_all_katakana(surf)
                if (
                    corpus_pair
                    and not is_always
                    and is_noun_or_kata
                    and not is_pure_ascii_alpha(surf)
                    and not is_ascii_digits(surf)
                ):
                    rtot = reading_total.get(reading, 0)
                    cnt = corpus_pair.get((reading, surf), 0)
                    if rtot >= 15:
                        share = cnt / rtot
                        hira_share = corpus_pair.get((reading, reading), 0) / rtot
                        if (
                            cnt >= 15
                            and share >= 0.45
                            and reading_second_share.get(reading, 0.0) < 0.16
                            and (reading, surf) not in jmdict_uk_kanji
                            and not (has_kanji(surf) and hira_share >= 0.25)
                        ):
                            scale = min(1.0, share / 0.6)
                            boost = int(
                                min(480, 65.0 * math.log(1.0 + cnt / 15.0) * scale)
                            )
                            cost = max(500, cost - boost)
                        elif (
                            features[lid].startswith("名詞,固有名詞,")
                            and rtot >= 100
                            and cnt == 0
                        ):
                            cost = min(15000, cost + 350)
                        elif (
                            has_kanji(surf)
                            and hira_share >= 0.65
                            and share < 0.12
                            and rtot >= 30
                        ):
                            cost = min(15000, cost + 650)

                key = (reading, surf, lid, rid)
                if is_always:
                    prev = always_entries.get(key)
                    if prev is None or cost < prev:
                        always_entries[key] = cost
                else:
                    prev = ranked_entries.get(key)
                    if prev is None or cost < prev:
                        ranked_entries[key] = cost

    # 5b. Load Mozc OSS aux_dictionary.tsv (official Mozc cost overrides, e.g. よろしくおねがいします -> よろしくお願いします)
    aux_path = mozc_data / "dictionary_oss" / "aux_dictionary.tsv"
    if aux_path.is_file():
        by_pair: dict[tuple[str, str], tuple[int, int, int, bool]] = {}
        for (r, s, lid, rid), c in always_entries.items():
            prev = by_pair.get((r, s))
            if prev is None or c < prev[2]:
                by_pair[(r, s)] = (lid, rid, c, True)
        for (r, s, lid, rid), c in ranked_entries.items():
            prev = by_pair.get((r, s))
            if prev is None or c < prev[2]:
                by_pair[(r, s)] = (lid, rid, c, False)
        for line in aux_path.read_text(encoding="utf-8").splitlines():
            if not line or line.startswith("#"):
                continue
            cols = line.split("\t")
            if len(cols) < 5:
                continue
            r, surf, base_r, base_s = cols[0], cols[1], cols[2], cols[3]
            if not encode_reading(r):
                continue
            ref = by_pair.get((base_r, base_s))
            if ref is None:
                continue
            lid, rid, base_cost, base_always = ref
            new_cost = max(0, min(15000, base_cost + int(cols[4])))
            existing_pairs.add((r, surf))
            target_dict = always_entries if base_always else ranked_entries
            key = (r, surf, lid, rid)
            prev = target_dict.get(key)
            if prev is None or new_cost < prev:
                target_dict[key] = new_cost

    # 6. Merge modern SudachiDict (Apache-2.0) vocabulary not present in Mozc OSS
    canon_pos = build_sudachi_pos_mapper(features)
    sudachi_added = load_sudachi_entries(
        [fetched["sudachi_small"], fetched["sudachi_core"]],
        canon_pos,
        existing_pairs,
        corpus_pair,
        corpus_surf,
        max_additions=args.max_sudachi,
    )
    print(
        f"Merged {len(sudachi_added)} modern entries from SudachiDict core/small",
        file=sys.stderr,
    )
    for reading, lid, rid, cost, surf in sudachi_added:
        existing_pairs.add((reading, surf))
        key = (reading, surf, lid, rid)
        prev = ranked_entries.get(key)
        if prev is None or cost < prev:
            ranked_entries[key] = cost

    # 7. Merge missing common JMdict entries
    jmdict_added = 0
    noun_id = canon_pos["noun_general"]
    for reading, surf, is_common in jmdict_extras:
        if (reading, surf) in existing_pairs:
            continue
        if not is_common:
            continue
        existing_pairs.add((reading, surf))
        cost = 5600 if is_all_hiragana(surf) or is_all_katakana(surf) else 6200
        key = (reading, surf, noun_id, noun_id)
        if key not in ranked_entries:
            ranked_entries[key] = cost
            jmdict_added += 1
    print(
        f"Merged {jmdict_added} supplementary common entries from JMdict",
        file=sys.stderr,
    )

    # 8. Select final entry budget cleanly & deterministically
    max_entries = args.max_entries
    always_list = [
        (reading, surf, lid, rid, cost)
        for (reading, surf, lid, rid), cost in always_entries.items()
    ]
    remaining_budget = max(0, max_entries - len(always_list))

    # Rank remaining entries by priority score: strongly keep corpus-attested & JMdict common words,
    # then lower-cost general/proper entries.
    def rank_key(
        item: tuple[tuple[str, str, int, int], int],
    ) -> tuple[int, str, str, int, int]:
        (reading, surf, lid, rid), cost = item
        adj = cost
        if (reading, surf) in jmdict_common:
            adj -= 800
        ccnt = corpus_pair.get((reading, surf), 0)
        if ccnt >= 2:
            adj -= int(min(3000, 500.0 * math.log(1.0 + ccnt)))
        elif features[lid].startswith("名詞,固有名詞,"):
            adj += 450
        return (adj, reading, surf, lid, rid)

    top_ranked = sorted(ranked_entries.items(), key=rank_key)[:remaining_budget]
    final_entries: list[tuple[str, str, int, int, int]] = always_list + [
        (reading, surf, lid, rid, cost)
        for (reading, surf, lid, rid), cost in top_ranked
    ]
    # Deterministic canonical order: (reading, cost, surf, lid, rid)
    final_entries.sort(key=lambda x: (x[0], x[4], x[1], x[2], x[3]))

    # 9. Pack ENTR + STRP + TRIE + POST
    strp = StringPool()
    entr_recs = bytearray()
    postings_by_key: dict[bytes, list[int]] = defaultdict(list)
    surf_to_best_eid: dict[str, int] = {}
    surf_best_cost: dict[str, int] = {}
    eq_read_cnt = 0
    eq_kata_cnt = 0

    for eid, (reading, surf, lid, rid, cost) in enumerate(final_entries):
        cost_i16 = max(-32768, min(32767, cost))
        if surf == reading:
            surf_off = K_SURF_EQ_READING
            surf_len = 0
            eq_read_cnt += 1
        elif surf == hiragana_to_katakana(reading):
            surf_off = K_SURF_EQ_KATAKANA
            surf_len = 0
            eq_kata_cnt += 1
        else:
            surf_off, surf_len = strp.intern(surf)
            assert (surf_off & (K_SURF_EQ_READING | K_SURF_EQ_KATAKANA)) == 0
            assert surf_len <= 0xFFFF
        entr_recs += struct.pack("<I3Hh", surf_off, surf_len, lid, rid, cost_i16)
        rkey = encode_reading(reading)
        assert rkey is not None
        postings_by_key[rkey].append(eid)

        prev_c = surf_best_cost.get(surf)
        if prev_c is None or cost_i16 < prev_c:
            surf_best_cost[surf] = cost_i16
            surf_to_best_eid[surf] = eid

    entr_bytes = struct.pack("<4I", len(final_entries), 0, 0, 0) + bytes(entr_recs)
    strp_bytes = strp.bytes()
    trie_bytes, post_bytes, node_count, edge_count, post_count = (
        build_trie_and_postings(postings_by_key)
    )

    # 10. Pack BIGR (sparse CSR from optional --corpus-counts)
    bigr_map: dict[int, list[tuple[int, int]]] = defaultdict(list)
    kata_particle_noise = {"ノ", "ハ", "ガ", "ヲ", "ニ", "ト", "デ", "ヘ", "モ", "ヤ"}
    if corpus_bi:
        prev_tot: dict[int, int] = defaultdict(int)
        filtered_bi: list[tuple[int, int, int]] = []
        for (w1, w2), cnt in corpus_bi.items():
            if cnt < 10:
                continue
            if w1 in kata_particle_noise or w2 in kata_particle_noise:
                continue
            id1 = surf_to_best_eid.get(w1)
            id2 = surf_to_best_eid.get(w2)
            if id1 is not None and id2 is not None:
                prev_tot[id1] += cnt
                filtered_bi.append((cnt, id1, id2))
        filtered_bi.sort(key=lambda x: (-x[0], x[1], x[2]))
        for cnt, id1, id2 in filtered_bi[: args.max_bigrams]:
            prob = cnt / (prev_tot[id1] + 10.0)
            # Gentle negative cost bonus so high-PMI bigrams disambiguate homophones without overriding grammar.
            bonus = -int(
                round(max(0.0, min(950.0, (math.log(max(prob, 1e-9)) + 7.0) * 115.0)))
            )
            if bonus < 0:
                bigr_map[id1].append((id2, bonus))

    bigr_prev_keys = sorted(bigr_map.keys())
    bigr_index = bytearray()
    bigr_targets = bytearray()
    total_bigrams = 0
    for pid in bigr_prev_keys:
        tlist = sorted(bigr_map[pid], key=lambda x: x[0])
        bigr_index += struct.pack("<2I2H", pid, total_bigrams, len(tlist), 0)
        for nid, delta in tlist:
            bigr_targets += struct.pack("<IhH", nid, max(-32768, min(32767, delta)), 0)
        total_bigrams += len(tlist)
    bigr_bytes = (
        struct.pack("<4I", len(bigr_prev_keys), total_bigrams, 0, 0)
        + bytes(bigr_index)
        + bytes(bigr_targets)
    )

    # 11. Pack BNDS, SUFX, RCOR, ROMA, SKNJ, SYMB, USRP
    bnds_bytes = (
        struct.pack("<4I", pos_count, seg_rc, seg_lc, len(seg_bits))
        + struct.pack(f"<{pos_count}H", *prefix_pen)
        + struct.pack(f"<{pos_count}H", *suffix_pen)
        + struct.pack(f"<{pos_count}H", *seg_rid_map)
        + struct.pack(f"<{pos_count}H", *seg_lid_map)
        + seg_bits
    )
    sufx_bytes = build_sufx_section(mozc_data)
    rcor_bytes = build_rcor_section(mozc_data)
    roma_bytes = build_roma_section(mozc_data)
    sknj_bytes = build_sknj_section(mozc_data)
    symb_bytes = build_symb_section(mozc_data, cldr_emoji)
    usrp_bytes = struct.pack("<4I", len(user_pos_entries), 0, 0, 0) + b"".join(
        struct.pack("<3Hh", pt, lid, rid, cost)
        for pt, lid, rid, cost in user_pos_entries
    )

    sections = [
        ("TRIE", trie_bytes, node_count),
        ("POST", post_bytes, post_count),
        ("ENTR", entr_bytes, len(final_entries)),
        ("STRP", strp_bytes, len(strp_bytes)),
        ("CONN", conn_bytes, pos_count),
        ("BIGR", bigr_bytes, total_bigrams),
        ("BNDS", bnds_bytes, pos_count),
        ("SUFX", sufx_bytes, struct.unpack_from("<I", sufx_bytes, 0)[0]),
        ("RCOR", rcor_bytes, struct.unpack_from("<I", rcor_bytes, 0)[0]),
        ("ROMA", roma_bytes, struct.unpack_from("<I", roma_bytes, 0)[0]),
        ("SKNJ", sknj_bytes, struct.unpack_from("<I", sknj_bytes, 0)[0]),
        ("SYMB", symb_bytes, struct.unpack_from("<I", symb_bytes, 0)[0]),
        ("USRP", usrp_bytes, len(user_pos_entries)),
    ]

    blob = pack_ja_dict(sections)
    out_path = out_dir / "ja.dict"
    tmp_path = out_dir / "ja.dict.tmp"
    tmp_path.write_bytes(blob)
    tmp_path.replace(out_path)

    sec_sizes = {tag: len(data) for tag, data, _ in sections}
    stats = {
        "file_bytes": len(blob),
        "file_mb": f"{len(blob) / (1024 * 1024):.2f} MB",
        "sha256": hashlib.sha256(blob).hexdigest(),
        "entries": len(final_entries),
        "entries_eq_reading": eq_read_cnt,
        "entries_eq_katakana": eq_kata_cnt,
        "unique_readings": len(postings_by_key),
        "trie_nodes": node_count,
        "trie_edges": edge_count,
        "postings": post_count,
        "pos_count": pos_count,
        "segmenter_classes": [seg_rc, seg_lc],
        "bigrams": total_bigrams,
        "sudachi_added": len(sudachi_added),
        "jmdict_added": jmdict_added,
        "section_bytes": sec_sizes,
    }
    write_manifests(
        out_dir,
        mozc_data,
        fetched["sudachi_legal"],
        Path(args.corpus_counts) if args.corpus_counts else None,
        stats,
    )
    print(f"Built {out_path} ({stats['file_mb']}, sha256={stats['sha256'][:16]}...)")
    for tag, sz in sec_sizes.items():
        print(f"  {tag}: {sz / 1024:.1f} KB")


def main() -> int:
    ap = argparse.ArgumentParser(
        description="Build SebType's openly licensed ja.dict (SBJA v1) binary lexicon"
    )
    ap.add_argument(
        "--out",
        default=str(ROOT / "build" / "ja-dict"),
        help="Output directory",
    )
    ap.add_argument(
        "--cache",
        default=str(default_cache_dir()),
        help="Download cache directory",
    )
    ap.add_argument(
        "--mozc-data",
        default="",
        help="Path to an upstream google/mozc src/data directory (required when rebuilding ja.dict from scratch)",
    )
    ap.add_argument(
        "--corpus-counts",
        default=None,
        help="Optional TSV of train-split unigram/bigram counts",
    )
    ap.add_argument(
        "--max-entries",
        type=int,
        default=480000,
        help="Maximum lexicon entries to pack (default: 480000)",
    )
    ap.add_argument(
        "--max-sudachi",
        type=int,
        default=80000,
        help="Maximum SudachiDict modern additions (default: 80000)",
    )
    ap.add_argument(
        "--max-bigrams",
        type=int,
        default=150000,
        help="Maximum word bigrams to keep (default: 150000)",
    )
    ap.add_argument(
        "--offline",
        action="store_true",
        help="Fail instead of downloading missing cache files",
    )
    args = ap.parse_args()
    build(args)
    return 0


if __name__ == "__main__":
    sys.exit(main())
