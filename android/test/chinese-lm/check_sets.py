"""Validates the 4-tier Chinese benchmark sets (manifest integrity, test/dev disjointness,
zh.dict reading validity, clean-chat hygiene: zero ASR 呃/嗯 fillers & zero empty-ctx 她/它).

  python3 android/test/chinese-lm/check_sets.py [DEV_DIR]
"""

import re
import struct
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
SETS = HERE / "sets"
ZH_DICT = REPO / "data/chinese/zh.dict"
MANIFEST = SETS / "manifest.tsv"
ASR_FILLER = re.compile(r"[呃嗯]")


def load_manifest():
    rows = []
    lines = MANIFEST.read_text(encoding="utf-8").splitlines()
    hdr = lines[0].split("\t")
    for line in lines[1:]:
        if not line.strip() or line.startswith("#"):
            continue
        rows.append(dict(zip(hdr, line.split("\t"))))
    return rows


def load_zh_dict_readings(path):
    data = Path(path).read_bytes()
    magic, _, _, _, _, nsec = struct.unpack_from("<4sIIIII", data, 0)
    assert magic == b"SBZH"
    secs = {}
    for i in range(nsec):
        tag, off, sz, cnt = struct.unpack_from("<4sIII", data, 24 + i * 16)
        secs[tag.decode("ascii")] = (off, sz, cnt)
    soff, _, scnt = secs["SYLB"]
    syls = [
        struct.unpack_from("<8sB", data, soff + i * 12)[0][
            : struct.unpack_from("<8sB", data, soff + i * 12)[1]
        ].decode("ascii")
        for i in range(scnt)
    ]
    coff, _, _ = secs["CHAR"]
    char_cnt, read_cnt, _, _ = struct.unpack_from("<IIII", data, coff)
    cps = struct.unpack_from(f"<{char_cnt}I", data, coff + 16)
    roffs = struct.unpack_from(f"<{char_cnt + 1}I", data, coff + 16 + char_cnt * 4)
    rsyls = struct.unpack_from(
        f"<{read_cnt}H", data, coff + 16 + char_cnt * 4 + (char_cnt + 1) * 4
    )
    return {
        chr(cps[i]): {syls[rsyls[j]] for j in range(roffs[i], roffs[i + 1])}
        for i in range(char_cnt)
    }


def can_spell(target, keys, char_reads):
    """True iff KEYS can be partitioned into valid zh.dict readings for each char of TARGET."""
    n = len(target)
    memo = {}

    def dfs(ci, ki):
        if ci == n:
            return ki == len(keys)
        state = (ci, ki)
        if state in memo:
            return memo[state]
        allowed = char_reads.get(target[ci], ())
        for rd in allowed:
            if keys.startswith(rd, ki) and dfs(ci + 1, ki + len(rd)):
                memo[state] = True
                return True
            if rd == "lve" and keys.startswith("lue", ki) and dfs(ci + 1, ki + 3):
                memo[state] = True
                return True
            if rd == "nve" and keys.startswith("nue", ki) and dfs(ci + 1, ki + 3):
                memo[state] = True
                return True
        memo[state] = False
        return False

    return dfs(0, 0)


def main():
    dev_dir = Path(sys.argv[1]) if len(sys.argv) > 1 else (HERE / "dev")
    manifest = load_manifest()
    char_reads = load_zh_dict_readings(ZH_DICT) if ZH_DICT.exists() else None
    errors = []

    seen_files = set()
    for entry in manifest:
        f = SETS / entry["file"]
        if not f.is_file() or f.stat().st_size == 0:
            errors.append(f"missing or empty manifest set file: {f}")
            continue
        if entry["file"] in seen_files:
            continue
        seen_files.add(entry["file"])

        role = entry["role"]
        name = entry["name"]
        rows = [
            l.split("\t")
            for l in f.read_text(encoding="utf-8").splitlines()
            if l.strip()
        ]
        # Clean-chat hygiene checks
        if name in ("chat-daily", "sent-chat", "long-chat"):
            for idx, r in enumerate(rows):
                ctx, keys, tgt = r[0], r[1], r[2]
                if ASR_FILLER.search(tgt) or ASR_FILLER.search(ctx):
                    errors.append(
                        f"{entry['file']}:{idx + 1} ASR filler in {ctx!r}/{tgt!r}"
                    )
                if not ctx and ("她" in tgt or "它" in tgt):
                    errors.append(
                        f"{entry['file']}:{idx + 1} empty-ctx pronoun ambiguity in {tgt!r}"
                    )

        # Reading validity checks on exact-pinyin sets
        if char_reads and role in (
            "chat",
            "spoken",
            "compounds",
            "exact_protect",
            "three_syl",
            "fuzzy_on_exact",
            "ctx_long",
            "multiturn",
        ):
            for idx, r in enumerate(rows):
                keys, tgt = r[1], r[2]
                if not can_spell(tgt, keys, char_reads):
                    errors.append(
                        f"{entry['file']}:{idx + 1} invalid reading {keys!r} for {tgt!r}"
                    )

        # Reading & initial-letter validity checks on ctx_disambig
        if char_reads and role == "ctx_disambig":
            for idx, r in enumerate(rows):
                keys, tgt = r[1], r[2]
                note = r[3] if len(r) > 3 else ""
                if "tag=abbr" in note:
                    if len(keys) != len(tgt) or any(
                        not any(rd.startswith(ch_k) for rd in char_reads.get(ch_t, ()))
                        for ch_t, ch_k in zip(tgt, keys)
                    ):
                        errors.append(
                            f"{entry['file']}:{idx + 1} invalid abbr {keys!r} for {tgt!r}"
                        )
                elif not can_spell(tgt, keys, char_reads):
                    errors.append(
                        f"{entry['file']}:{idx + 1} invalid reading {keys!r} for {tgt!r}"
                    )

        # Nine-key digit check
        if role == "ninekey":
            for idx, r in enumerate(rows):
                keys = r[1]
                if not keys or not all(c in "23456789'" for c in keys):
                    errors.append(
                        f"{entry['file']}:{idx + 1} invalid 9-key digits {keys!r}"
                    )

        # Test/dev disjointness check for curated sets
        if dev_dir and name in (
            "chat-daily",
            "chat-spoken",
            "compounds-in-phrase",
            "exact-protect",
            "three-syl",
            "fuzzy-on-exact",
            "ninekey-chat",
            "user-learn",
        ):
            df = dev_dir / f"dev-{entry['file']}"
            if not df.is_file():
                errors.append(f"missing dev mirror: {df}")
            else:
                test_tgts = {r[2] for r in rows}
                dev_tgts = {
                    l.split("\t")[2]
                    for l in df.read_text(encoding="utf-8").splitlines()
                    if l.strip()
                }
                shared = test_tgts & dev_tgts
                if shared:
                    errors.append(
                        f"{entry['file']} shares {len(shared)} targets with {df.name}: {sorted(shared)[:5]}"
                    )

    if errors:
        for e in errors[:30]:
            print("FAIL", e)
        print(f"Total errors: {len(errors)}")
        return 1
    print(
        f"PASS check_sets: {len(manifest)} manifest entries ({len(seen_files)} files) validated cleanly"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
