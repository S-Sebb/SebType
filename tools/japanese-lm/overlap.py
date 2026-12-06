"""Checks that SebType's Japanese training corpus has ZERO overlap with all held-out test sets
(android/test/japanese-lm/sets/*.tsv) and dev sets (RUN_DIR/dev/*.tsv).

  overlap.py RUN_DIR

Checks every training *.txt file in RUN_DIR/data/corpus (excluding *.dev.txt):
1. Exact 10-char substring overlap with any test/dev item (context + target), or whole
   6-9 char item match -> MUST BE 0 (else exits 1).
2. Normalized (punctuation-stripped, common.norm_dedup_key) match against any test/dev
   target or clause of >= 6 chars -> MUST BE 0 (else exits 1).
3. Next-word tail overlap (last 4 chars of context + target): reported for reference only
   (ordinary Japanese phrase frequency, not a leak).
"""

import multiprocessing as mp
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import common

SETS = Path(__file__).resolve().parents[2] / "android/test/japanese-lm/sets"
N = 10
SKIP_TSV_SUFFIXES = ("-credits.tsv", "wikinews-articles.tsv")
CLAUSE_SET_PREFIXES = ("sent-", "long-", "romaji-variants", "typo")


def harness(dirs: list[Path]):
    items, norm_items, tails = [], [], set()
    for d in dirs:
        if not d.is_dir():
            continue
        for f in sorted(d.glob("*.tsv")):
            if f.name.endswith(SKIP_TSV_SUFFIXES):
                continue
            stem = f.stem.removeprefix("dev-")
            is_clause_set = stem.startswith(CLAUSE_SET_PREFIXES)
            for line in f.read_text(encoding="utf-8").splitlines():
                if not line.strip():
                    continue
                parts = line.split("\t")
                if len(parts) < 3:
                    continue
                ctx, _, target = parts[:3]
                full = ctx + target
                if len(full) >= 6:
                    items.append((f.stem, full))
                if is_clause_set:
                    nk = common.norm_dedup_key(target)
                    if len(nk) >= 6:
                        norm_items.append((f.stem, nk))
                if stem.startswith("next-") and len(ctx) >= 4:
                    tails.add(ctx[-4:] + target)
    return items, norm_items, tails


GRAMS: dict[str, set[int]] = {}
NORMS: dict[str, set[int]] = {}
TAILS: set[str] = set()
TAIL_LENS: list[int] = []


def scan(part):
    path, start, end = part
    raw_lines = norm_lines = 0
    hit_raw, hit_norm, hit_tails = set(), set(), set()
    with open(path, "rb") as f:
        f.seek(start)
        if start:
            f.readline()
        while f.tell() <= end:
            line = f.readline()
            if not line:
                break
            s = line.decode("utf-8").rstrip("\n")
            raw_hit = False
            for n in range(6, N + 1):
                for i in range(len(s) - n + 1):
                    g = s[i : i + n]
                    if g in GRAMS:
                        raw_hit = True
                        hit_raw |= GRAMS[g]
            norm_hit = False
            nk = common.norm_dedup_key(s)
            if nk in NORMS:
                norm_hit = True
                hit_norm |= NORMS[nk]
            for m in common.RE_JA_CLAUSE.finditer(s):
                c = m.group(0)
                if len(c) >= 6 and c in NORMS:
                    norm_hit = True
                    hit_norm |= NORMS[c]
            for n in TAIL_LENS:
                for i in range(len(s) - n + 1):
                    if s[i : i + n] in TAILS:
                        hit_tails.add(s[i : i + n])
            raw_lines += raw_hit
            norm_lines += norm_hit
    return raw_lines, norm_lines, hit_raw, hit_norm, hit_tails


def scan_corpus(corpus_dir: Path, items, norm_items, tails=()):
    global GRAMS, NORMS, TAILS, TAIL_LENS
    files = sorted(
        f
        for f in Path(corpus_dir).glob("*.txt")
        if not f.name.endswith(".dev.txt") and f.stat().st_size > 0
    )
    if not files:
        raise ValueError(f"no non-empty training corpus files in {corpus_dir}")
    GRAMS = {}
    for k, (_, t) in enumerate(items):
        n = min(N, len(t))
        for i in range(len(t) - n + 1):
            GRAMS.setdefault(t[i : i + n], set()).add(k)
    NORMS = {}
    for k, (_, nk) in enumerate(norm_items):
        NORMS.setdefault(nk, set()).add(k)
    TAILS = set(tails)
    TAIL_LENS = sorted({len(t) for t in TAILS})
    size = 64 << 20
    parts = [
        (f, s, min(s + size, f.stat().st_size))
        for f in files
        for s in range(0, f.stat().st_size, size)
    ]
    raw_lines = norm_lines = 0
    hit_raw, hit_norm, hit_tails = set(), set(), set()
    with mp.Pool(16) as pool:
        for rl, nl, hr, hn, ht in pool.imap_unordered(scan, parts):
            raw_lines += rl
            norm_lines += nl
            hit_raw |= hr
            hit_norm |= hn
            hit_tails |= ht
    return raw_lines, norm_lines, hit_raw, hit_norm, hit_tails


def main(run: str) -> int:
    run_path = Path(run)
    dev_dir = run_path / "dev"
    if not dev_dir.is_dir() or not list(dev_dir.glob("dev-*.tsv")):
        raise SystemExit(f"overlap.py: missing dev sets in {dev_dir}")
    items, norm_items, tails = harness([SETS, dev_dir])
    raw_lines, norm_lines, hit_raw, hit_norm, hit_tails = scan_corpus(
        run_path / "data/corpus", items, norm_items, tails
    )
    by_set_raw: dict[str, int] = {}
    for k in hit_raw:
        by_set_raw[items[k][0]] = by_set_raw.get(items[k][0], 0) + 1
    by_set_norm: dict[str, int] = {}
    for k in hit_norm:
        by_set_norm[norm_items[k][0]] = by_set_norm.get(norm_items[k][0], 0) + 1
    print(
        f"corpus lines sharing 10 chars in a row (or whole 6-9 char item): {raw_lines} "
        f"({len(hit_raw)} of {len(items)} items {by_set_raw})"
    )
    print(
        f"corpus lines matching normalized >=6-char target/clause: {norm_lines} "
        f"({len(hit_norm)} of {len(norm_items)} targets {by_set_norm})"
    )
    print(
        f"next-word items whose last 4 context chars + word occur in corpus: "
        f"{len(hit_tails)} of {len(tails)} distinct (ordinary Japanese, not a leak)"
    )
    return raw_lines + norm_lines


if __name__ == "__main__":
    sys.exit(1 if main(sys.argv[1]) else 0)
