#!/usr/bin/env python3
"""Builds SebType's openly licensed Wubi 86 binary lexicon (wb86.dict, SBWB v1) — zero GPL.

Sources (all pinned by version/commit and verified by SHA-256):
  - fcitx/libime table-20240108.tar.zst (wbx.txt): LGPL-2.1-or-later
    (Copyright 2002-2005 Yuking, 2014-2026 Weng Xuetian / CSSlayer; REUSE-attested)
  - jieba dict.txt (MIT): word frequencies for prefix-completion and z-wildcard ranking
  - OpenCC 1.1.9 (Apache-2.0): STPhrases, STCharacters, TSPhrases, TSCharacters for 简⇄繁

Output license: compiled wb86.dict is distributed under LGPL-3.0-or-later (combining
LGPL-2.1-or-later, MIT, and Apache-2.0 sources; strictly zero GPL/AGPL). This script is Apache-2.0.
Every network download uses curl --limit-rate 35M (<= 300 Mbit/s, tools/check-downloads.py).
"""

import argparse
import hashlib
import io
import math
import shutil
import struct
import subprocess
import sys
import tarfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent

# --- Pinned open sources (URL, SHA-256, cache filename, license, description) ---

LIBIME_TABLE_VER = "20240108"
JIEBA_COMMIT = "67fa2e36e72f69d9134b8a1037b83fbb070b9775"
OPENCC_VERSION = "1.1.9"

SOURCES = {
    "libime_table": {
        "url": f"https://download.fcitx-im.org/data/table-{LIBIME_TABLE_VER}.tar.zst",
        "sha256": "3e9d87b04a393f131723472c8eaa860dd23c378a3d4f6a9005513b2a95b3614b",
        "filename": f"wubi/table-{LIBIME_TABLE_VER}.tar.zst",
        "license": "LGPL-2.1-or-later",
        "desc": f"fcitx/libime table-{LIBIME_TABLE_VER}.tar.zst (wbx.txt)",
    },
    "jieba": {
        "url": f"https://raw.githubusercontent.com/fxsjy/jieba/{JIEBA_COMMIT}/jieba/dict.txt",
        "sha256": "7197c3211ddd98962b036cdf40324d1ea2bfaa12bd028e68faa70111a88e12a8",
        "filename": "7197c3211ddd98962b036cdf40324d1ea2bfaa12bd028e68faa70111a88e12a8-dict.txt",
        "license": "MIT",
        "desc": f"jieba dict.txt (commit {JIEBA_COMMIT[:12]})",
    },
    "opencc_st_phrases": {
        "url": f"https://raw.githubusercontent.com/BYVoid/OpenCC/ver.{OPENCC_VERSION}/data/dictionary/STPhrases.txt",
        "sha256": "17fece21a28f3db2dc32397abd73d21ae73261c3f295fa6a3fe64b5e8d8b554b",
        "filename": "17fece21a28f3db2dc32397abd73d21ae73261c3f295fa6a3fe64b5e8d8b554b-STPhrases.txt",
        "license": "Apache-2.0",
        "desc": f"OpenCC {OPENCC_VERSION} STPhrases.txt",
    },
    "opencc_st_chars": {
        "url": f"https://raw.githubusercontent.com/BYVoid/OpenCC/ver.{OPENCC_VERSION}/data/dictionary/STCharacters.txt",
        "sha256": "ed1d268e0ad028511dcf5b0089faed0a980ad332449ec11d481ceefde6879f41",
        "filename": "ed1d268e0ad028511dcf5b0089faed0a980ad332449ec11d481ceefde6879f41-STCharacters.txt",
        "license": "Apache-2.0",
        "desc": f"OpenCC {OPENCC_VERSION} STCharacters.txt",
    },
    "opencc_ts_phrases": {
        "url": f"https://raw.githubusercontent.com/BYVoid/OpenCC/ver.{OPENCC_VERSION}/data/dictionary/TSPhrases.txt",
        "sha256": "504169029c43f7f234b8e2ae470720af3657675c5574ff8aa0feb257e1dc5ce2",
        "filename": "504169029c43f7f234b8e2ae470720af3657675c5574ff8aa0feb257e1dc5ce2-TSPhrases.txt",
        "license": "Apache-2.0",
        "desc": f"OpenCC {OPENCC_VERSION} TSPhrases.txt",
    },
    "opencc_ts_chars": {
        "url": f"https://raw.githubusercontent.com/BYVoid/OpenCC/ver.{OPENCC_VERSION}/data/dictionary/TSCharacters.txt",
        "sha256": "6b5a0a799bea2bb22c001f635eaa3fc2904310f0c08addbff275477a80ecf09a",
        "filename": "6b5a0a799bea2bb22c001f635eaa3fc2904310f0c08addbff275477a80ecf09a-TSCharacters.txt",
        "license": "Apache-2.0",
        "desc": f"OpenCC {OPENCC_VERSION} TSCharacters.txt",
    },
    "jieba_license": {
        "url": f"https://raw.githubusercontent.com/fxsjy/jieba/{JIEBA_COMMIT}/LICENSE",
        "sha256": "18ba0984839f85853b29fadaf992f7dba8fd0ca0fbeae34de2b8735222dc7a37",
        "filename": "wubi/jieba-LICENSE.txt",
        "license": "MIT",
        "desc": f"jieba verbatim LICENSE (commit {JIEBA_COMMIT[:12]})",
    },
    "lgpl_3_0": {
        "url": "https://www.gnu.org/licenses/lgpl-3.0.txt",
        "sha256": "e3a994d82e644b03a792a930f574002658412f62407f5fee083f2555c5f23118",
        "filename": "wubi/lgpl-3.0.txt",
        "license": "LGPL-3.0",
        "desc": "GNU Lesser General Public License v3.0 text (FSF)",
    },
    "gpl_3_0": {
        "url": "https://www.gnu.org/licenses/gpl-3.0.txt",
        "sha256": "3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986",
        "filename": "wubi/gpl-3.0.txt",
        "license": "GPL-3.0",
        "desc": "GNU General Public License v3.0 text (required companion to LGPL-3.0)",
    },
    "lgpl_2_1": {
        "url": "https://www.gnu.org/licenses/old-licenses/lgpl-2.1.txt",
        "sha256": "20e50fe7aae3e56378ebf0417d9de904f55a0e61e4df315333e632a4d3555d95",
        "filename": "wubi/lgpl-2.1.txt",
        "license": "LGPL-2.1",
        "desc": "GNU Lesser General Public License v2.1 text (FSF, for fcitx/libime wbx.txt)",
    },
}

FLAG_SINGLE_CHAR = 1 << 0
FLAG_PHRASE = 1 << 1
FLAG_SYMBOL = 1 << 2


def is_han(ch: str) -> bool:
    cp = ord(ch)
    return (
        (0x3400 <= cp <= 0x4DBF)
        or (0x4E00 <= cp <= 0x9FFF)
        or (0xF900 <= cp <= 0xFAFF)
        or (0x20000 <= cp <= 0x3134F)
    )


def all_han(s: str) -> bool:
    return bool(s) and all(is_han(c) for c in s)


def pack_wubi_code(code: str) -> int:
    """Packs a 1..4 char 'a'..'y' Wubi 86 code into 20 bits preserving ASCII sort order."""
    if not (1 <= len(code) <= 4):
        raise ValueError(f"invalid Wubi code length: {code!r}")
    key = 0
    for i, ch in enumerate(code):
        if not ("a" <= ch <= "y"):
            raise ValueError(f"invalid Wubi code char: {code!r}")
        key |= (ord(ch) - ord("a") + 1) << ((3 - i) * 5)
    return key


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def fetch_source(cache_dir: Path, spec: dict, offline: bool = False) -> Path:
    dest = cache_dir / spec["filename"]
    if dest.is_file() and sha256_file(dest) == spec["sha256"]:
        return dest
    if offline:
        raise FileNotFoundError(
            f"Offline mode: cached source missing or hash mismatch: {dest}"
        )
    dest.parent.mkdir(parents=True, exist_ok=True)
    part = dest.with_suffix(dest.suffix + ".part")
    url = spec["url"]
    # Capped at 35 MiB/s (<= 300 Mbit/s, tools/check-downloads.py).
    subprocess.run(
        ["curl", "--limit-rate", "35M", "-fsSL", "-o", str(part), url], check=True
    )
    got = sha256_file(part)
    if got != spec["sha256"]:
        part.unlink(missing_ok=True)
        raise RuntimeError(
            f"SHA-256 mismatch for {url}: got {got}, expected {spec['sha256']}"
        )
    part.replace(dest)
    return dest


def extract_wbx_text(tar_zst_path: Path) -> str:
    """Extracts wbx.txt from table-*.tar.zst without external Python packages."""
    raw_tar: bytes | None = None
    try:
        from compression import zstd as py_zstd  # Python 3.14+

        raw_tar = py_zstd.decompress(tar_zst_path.read_bytes())
    except ImportError:
        pass

    if raw_tar is not None:
        with tarfile.open(fileobj=io.BytesIO(raw_tar), mode="r:") as tf:
            member = tf.getmember("wbx.txt")
            extracted = tf.extractfile(member)
            if extracted is None:
                raise RuntimeError("wbx.txt missing in tar archive")
            return extracted.read().decode("utf-8")

    if shutil.which("zstd"):
        raw_tar = subprocess.check_output(["zstd", "-dc", str(tar_zst_path)])
        with tarfile.open(fileobj=io.BytesIO(raw_tar), mode="r:") as tf:
            member = tf.getmember("wbx.txt")
            extracted = tf.extractfile(member)
            if extracted is None:
                raise RuntimeError("wbx.txt missing in tar archive")
            return extracted.read().decode("utf-8")

    return subprocess.check_output(
        ["tar", "--zstd", "-xOf", str(tar_zst_path), "wbx.txt"]
    ).decode("utf-8")


def parse_wbx(text: str) -> list[tuple[str, str, int]]:
    """Parses fcitx/libime wbx.txt into [(code, word, rank_in_code), ...]."""
    lines = text.splitlines()
    data_start = None
    for idx, line in enumerate(lines):
        if line.strip() == "[数据]":
            data_start = idx + 1
            break
    if data_start is None:
        raise RuntimeError("Missing [数据] header in wbx.txt")

    entries: list[tuple[str, str, int]] = []
    seen_pairs: set[tuple[str, str]] = set()
    rank_per_code: dict[str, int] = {}

    for line in lines[data_start:]:
        if not line or line.startswith(";"):
            continue
        sp = line.find(" ")
        if sp <= 0:
            continue
        code = line[:sp].strip()
        word = line[sp + 1 :]
        if not word or not word.strip():
            continue
        if not (1 <= len(code) <= 4) or not all("a" <= ch <= "y" for ch in code):
            continue
        if len(word.encode("utf-8")) > 255:
            continue
        pair = (code, word)
        if pair in seen_pairs:
            continue
        seen_pairs.add(pair)
        rank = rank_per_code.get(code, 0)
        rank_per_code[code] = rank + 1
        entries.append((code, word, rank))

    return entries


def load_jieba(path: Path) -> dict[str, int]:
    freqs: dict[str, int] = {}
    with open(path, "r", encoding="utf-8") as f:
        for line in f:
            parts = line.split()
            if len(parts) < 2:
                continue
            try:
                cnt = int(parts[1])
            except ValueError:
                continue
            if cnt > 0:
                w = parts[0]
                if cnt > freqs.get(w, 0):
                    freqs[w] = cnt
    return freqs


def load_opencc_table(path: Path) -> tuple[dict[int, int], dict[str, str]]:
    chars: dict[int, int] = {}
    phrases: dict[str, str] = {}
    with open(path, "r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) < 2:
                continue
            src = parts[0]
            dst = parts[1].split(" ")[0]
            if not src or not dst:
                continue
            if len(src) == 1 and len(dst) == 1:
                if src != dst:
                    chars[ord(src)] = ord(dst)
            else:
                # Preserve multi-character identity rules (e.g. 皇后 -> 皇后) so phrase conversion
                # overrides single-character mappings (e.g. 后 -> 後).
                phrases[src] = dst
    return chars, phrases


def align8(buf: bytearray) -> None:
    rem = len(buf) % 8
    if rem:
        buf.extend(b"\x00" * (8 - rem))


def pack_conv_section(
    s2t_chars: list[tuple[int, int]],
    t2s_chars: list[tuple[int, int]],
    s2t_phrases: list[tuple[str, str]],
    t2s_phrases: list[tuple[str, str]],
) -> bytes:
    """Packs OpenCC conversion tables identically to zh.dict's CONV section."""
    s2t_c = sorted(s2t_chars)
    t2s_c = sorted(t2s_chars)
    s2t_p = sorted(s2t_phrases, key=lambda kv: kv[0].encode("utf-8"))
    t2s_p = sorted(t2s_phrases, key=lambda kv: kv[0].encode("utf-8"))

    pool = bytearray()
    pool_map: dict[bytes, int] = {}

    def intern(s: str) -> tuple[int, int]:
        b = s.encode("utf-8")
        off = pool_map.get(b)
        if off is None:
            off = len(pool)
            pool.extend(b)
            pool_map[b] = off
        return off, len(b)

    s2t_p_recs = []
    s2t_max = 0
    for k, v in s2t_p:
        ko, kl = intern(k)
        vo, vl = intern(v)
        if kl <= 65535 and vl <= 65535:
            s2t_max = max(s2t_max, kl)
            s2t_p_recs.append((ko, vo, kl, vl))

    t2s_p_recs = []
    t2s_max = 0
    for k, v in t2s_p:
        ko, kl = intern(k)
        vo, vl = intern(v)
        if kl <= 65535 and vl <= 65535:
            t2s_max = max(t2s_max, kl)
            t2s_p_recs.append((ko, vo, kl, vl))

    sec = bytearray()
    sec.extend(
        struct.pack(
            "<IIIIIIII",
            len(s2t_c),
            len(s2t_p_recs),
            len(t2s_c),
            len(t2s_p_recs),
            s2t_max,
            t2s_max,
            len(pool),
            0,
        )
    )
    for src, dst in s2t_c:
        sec.extend(struct.pack("<II", src, dst))
    for src, dst in t2s_c:
        sec.extend(struct.pack("<II", src, dst))
    for ko, vo, kl, vl in s2t_p_recs:
        sec.extend(struct.pack("<IIHH", ko, vo, kl, vl))
    for ko, vo, kl, vl in t2s_p_recs:
        sec.extend(struct.pack("<IIHH", ko, vo, kl, vl))
    sec.extend(pool)
    return bytes(sec)


def pack_wb86_dict(
    entries: list[tuple[str, str, int]],
    jieba_freq: dict[str, int],
    s2t_chars: list[tuple[int, int]],
    t2s_chars: list[tuple[int, int]],
    s2t_phrases: list[tuple[str, str]],
    t2s_phrases: list[tuple[str, str]],
) -> tuple[bytes, dict[str, int]]:
    """Packs entries, reverse lookup index, and OpenCC CONV into SBWB v1 binary."""
    max_log_j = max((math.log1p(v) for v in jieba_freq.values()), default=1.0) or 1.0

    # Sort entries strictly by (packed_code_key, original_rank_in_code)
    prepared: list[tuple[int, int, str, str, int, int]] = []
    for code, word, rank in entries:
        key = pack_wubi_code(code)
        han = all_han(word)
        flags = 0
        if len(word) == 1 and han:
            flags |= FLAG_SINGLE_CHAR
        elif len(word) > 1 and han:
            flags |= FLAG_PHRASE
        else:
            flags |= FLAG_SYMBOL

        jf = jieba_freq.get(word, 0)
        # Scale jieba log-frequency into [0..56000], plus Han & rank bonuses so
        # prefix completions and z-wildcards prefer common Han words over rare/symbol entries.
        j_score = int(round((math.log1p(jf) / max_log_j) * 56000.0)) if jf > 0 else 0
        han_bonus = 4000 if han else 0
        rank_bonus = max(0, 1500 - rank * 150)
        short_bonus = (4 - len(code)) * 600 if han else 0
        freq = max(1, min(65535, j_score + han_bonus + rank_bonus + short_bonus))
        prepared.append((key, rank, code, word, freq, flags))

    prepared.sort(key=lambda r: (r[0], r[1]))

    # Intern UTF-8 strings cleanly in deterministic order
    str_pool = bytearray()
    str_intern: dict[bytes, tuple[int, int]] = {}

    # Track shortest and fullest codes per unique text for REVX
    # Value: [short_len, short_rank, short_key, full_len, full_rank, full_key]
    rev_map: dict[bytes, list[int]] = {}

    entr_records = bytearray()
    for key, rank, code, word, freq, flags in prepared:
        wb = word.encode("utf-8")
        loc = str_intern.get(wb)
        if loc is None:
            loc = (len(str_pool), len(wb))
            str_pool.extend(wb)
            str_intern[wb] = loc
        off, blen = loc
        entr_records.extend(struct.pack("<IIHBB", key, off, freq, blen, flags))

        clen = len(code)
        rec = rev_map.get(wb)
        if rec is None:
            rev_map[wb] = [clen, rank, key, clen, rank, key]
        else:
            # Prefer shorter code; tie-break by lower rank, then smaller code key
            rec[0], rec[1], rec[2] = min((rec[0], rec[1], rec[2]), (clen, rank, key))
            # Prefer longer code (full 4-code); tie-break by lower rank, then smaller code key
            if (-clen, rank, key) < (-rec[3], rec[4], rec[5]):
                rec[3], rec[4], rec[5] = clen, rank, key

    # ENTR section
    entr_sec = bytearray()
    entr_sec.extend(struct.pack("<IIII", len(prepared), len(str_pool), 0, 0))
    entr_sec.extend(entr_records)
    entr_sec.extend(str_pool)

    # REVX section (sorted lexicographically by UTF-8 bytes)
    rev_items = sorted(rev_map.items(), key=lambda kv: kv[0])
    revx_sec = bytearray()
    revx_sec.extend(struct.pack("<IIII", len(rev_items), 0, 0, 0))
    for wb, rec in rev_items:
        off, blen = str_intern[wb]
        revx_sec.extend(struct.pack("<IIIBBBB", off, rec[2], rec[5], blen, 0, 0, 0))

    # CONV section
    conv_sec = pack_conv_section(s2t_chars, t2s_chars, s2t_phrases, t2s_phrases)

    sections: list[tuple[bytes, bytes, int]] = [
        (b"ENTR", bytes(entr_sec), len(prepared)),
        (b"REVX", bytes(revx_sec), len(rev_items)),
        (b"CONV", conv_sec, len(s2t_chars) + len(s2t_phrases)),
    ]

    header_size = 24
    table_size = 16 * len(sections)
    body = bytearray()
    body.extend(b"\x00" * table_size)
    align8(body)

    descs = bytearray()
    for tag, payload, count in sections:
        align8(body)
        sec_offset = header_size + len(body)
        descs.extend(struct.pack("<4sIII", tag, sec_offset, len(payload), count))
        body.extend(payload)
    align8(body)
    body[:table_size] = descs

    file_size = header_size + len(body)
    checksum = zlib.crc32(body) & 0xFFFFFFFF
    header = struct.pack("<4sIIIII", b"SBWB", 1, 0, file_size, checksum, len(sections))
    out = bytes(header) + bytes(body)

    stats = {
        "entries": len(prepared),
        "unique_texts": len(rev_items),
        "string_pool_bytes": len(str_pool),
        "s2t_chars": len(s2t_chars),
        "s2t_phrases": len(s2t_phrases),
        "t2s_chars": len(t2s_chars),
        "t2s_phrases": len(t2s_phrases),
    }
    return out, stats


def write_manifests(out_dir: Path, fetched: dict[str, Path], stats: dict) -> None:
    lines = [
        "SebType Wubi 86 binary lexicon (wb86.dict, SBWB v1) — Build Manifest",
        "=====================================================================",
        "",
        "Zero-GPL open data sources (all pinned and SHA-256 verified):",
    ]
    for s in SOURCES.values():
        lines.append(f"- {s['desc']}")
        lines.append(f"  License: {s['license']}")
        lines.append(f"  URL:     {s['url']}")
        lines.append(f"  SHA-256: {s['sha256']}")
    lines.extend(
        [
            "",
            "Build summary:",
            *(f"  {k}: {v}" for k, v in stats.items()),
            "",
        ]
    )
    (out_dir / "SOURCE.txt").write_text("\n".join(lines), encoding="utf-8")

    mit_jieba = fetched["jieba_license"].read_text(encoding="utf-8").strip()
    apache_text = (ROOT / "LICENSE-SebType").read_text(encoding="utf-8").strip()
    lgpl21_text = fetched["lgpl_2_1"].read_text(encoding="utf-8").strip()
    lgpl30_text = fetched["lgpl_3_0"].read_text(encoding="utf-8").strip()
    gpl30_text = fetched["gpl_3_0"].read_text(encoding="utf-8").strip()
    lic = f"""SebType wb86.dict License Notice
================================

The compiled Wubi 86 binary lexicon `wb86.dict` is distributed under the
GNU Lesser General Public License v3.0 or later (LGPL-3.0-or-later).

It contains strictly zero GPL-only or AGPL-licensed material. It is compiled
from the following openly licensed upstream works (see SOURCE.txt for exact
pinned versions and SHA-256 checksums):

- fcitx/libime table-{LIBIME_TABLE_VER}.tar.zst (wbx.txt) — LGPL-2.1-or-later
  Copyright 2002-2005 Yuking <yuking_net@sohu.com>
  Copyright 2014-2026 Weng Xuetian / CSSlayer <wengxt@gmail.com>
  (Used under LGPL-3.0-or-later per the "or any later version" clause.)
- jieba dict.txt — MIT License (Copyright (c) 2013 Sun Junyi)
- OpenCC {OPENCC_VERSION} dictionaries — Apache License 2.0 (Copyright Carbo Kuo)

========================================================================
1. jieba — MIT License (verbatim)
========================================================================

{mit_jieba}

========================================================================
2. OpenCC {OPENCC_VERSION} — Apache License 2.0
========================================================================

{apache_text}

========================================================================
3. GNU Lesser General Public License v3.0 (distribution terms for wb86.dict)
========================================================================

{lgpl30_text}

========================================================================
4. GNU General Public License v3.0 (incorporated by reference in LGPL-3.0)
========================================================================

{gpl30_text}

========================================================================
5. fcitx/libime (wbx.txt) — GNU Lesser General Public License 2.1 or later
========================================================================

{lgpl21_text}
"""
    (out_dir / "LICENSE").write_text(lic, encoding="utf-8")


def build(args: argparse.Namespace) -> None:
    cache_dir = Path(args.cache).expanduser()
    out_dir = Path(args.out).expanduser()
    out_dir.mkdir(parents=True, exist_ok=True)

    fetched = {
        k: fetch_source(cache_dir, spec, offline=args.offline)
        for k, spec in SOURCES.items()
    }

    wbx_text = extract_wbx_text(fetched["libime_table"])
    entries = parse_wbx(wbx_text)
    jieba_freq = load_jieba(fetched["jieba"])

    st_ch, st_ph = load_opencc_table(fetched["opencc_st_chars"])
    st_ph_ch, st_ph_multi = load_opencc_table(fetched["opencc_st_phrases"])
    st_ch.update(st_ph_ch)
    st_ph.update(st_ph_multi)

    ts_ch, ts_ph = load_opencc_table(fetched["opencc_ts_chars"])
    ts_ph_ch, ts_ph_multi = load_opencc_table(fetched["opencc_ts_phrases"])
    ts_ch.update(ts_ph_ch)
    ts_ph.update(ts_ph_multi)

    data, inner_stats = pack_wb86_dict(
        entries=entries,
        jieba_freq=jieba_freq,
        s2t_chars=list(st_ch.items()),
        t2s_chars=list(ts_ch.items()),
        s2t_phrases=list(st_ph.items()),
        t2s_phrases=list(ts_ph.items()),
    )

    out_path = out_dir / "wb86.dict"
    tmp_path = out_dir / "wb86.dict.tmp"
    tmp_path.write_bytes(data)
    tmp_path.replace(out_path)

    stats = {
        "file_bytes": len(data),
        "file_mb": f"{len(data) / (1024 * 1024):.2f} MB",
        "sha256": hashlib.sha256(data).hexdigest(),
        **inner_stats,
    }
    write_manifests(out_dir, fetched, stats)
    print(f"Built {out_path} ({stats['file_mb']}, sha256={stats['sha256'][:16]}...)")
    for k, v in inner_stats.items():
        print(f"  {k}: {v}")


def main() -> int:
    ap = argparse.ArgumentParser(
        description="Build SebType's openly licensed wb86.dict binary lexicon"
    )
    ap.add_argument(
        "--out",
        default=str(ROOT / "build" / "wb86-dict"),
        help="Output directory",
    )
    ap.add_argument(
        "--cache",
        default=str(Path.home() / "scratch/SebType/cache"),
        help="Download cache directory",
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
