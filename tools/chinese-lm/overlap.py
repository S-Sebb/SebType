"""Checks that the training corpus doesn't hold the Chinese harness's test and dev items (#557: the dev sets
choose the checkpoint, so they must be held out too).

  overlap.py RUN_DIR

Counts, over the corpus's training files (the dev lines come from the dev sets' own documents):
- lines that share 10 characters in a row with a test or dev item (its context and target), or hold a whole
  item of 6 to 9 characters: corpus.py drops these, so it must be 0, else overlap.py exits 1;
- the items that share 10 characters in a row (or all of theirs) with a corpus line, by set;
- the next-word items whose last 4 context characters and the word appear in the corpus: ordinary Chinese
  overlaps here, so this is reported, not a leak.
"""

import multiprocessing as mp
import sys
from pathlib import Path

SETS = Path(__file__).resolve().parents[2] / "android/test/chinese-lm/sets"
DEV_SETS = Path(__file__).resolve().parents[2] / "android/test/chinese-lm/dev"
N = 10


def harness(dirs):
    items, tails = [], set()
    for f in sorted(f for d in dirs for f in d.glob("*.tsv")):
        if "wikinews-articles" in f.name or f.name == "manifest.tsv":
            continue
        for line in f.read_text(encoding="utf-8").splitlines():
            if not line.strip() or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) < 3:
                continue
            ctx, _, target = parts[:3]
            ctx_unesc = ctx.replace("\\n", "\n")
            full = ctx_unesc.replace("\n", "") + target
            if len(full) >= 6:
                items.append((f.stem, full))
            if "\n" in ctx_unesc:
                for seg in (ctx_unesc + target).split("\n"):
                    if len(seg) >= N:
                        items.append((f.stem, seg))
            stem = f.stem.removeprefix("dev-")
            if (stem.startswith("next-") or stem.startswith("ctx-next-")) and len(
                ctx_unesc
            ) >= 4:
                tails.add(ctx_unesc[-4:] + target)
    return items, tails


# Populated in each worker via _init_worker() so fork, forkserver (Python 3.14+ default), and spawn all work identically.
GRAMS = {}
TAILS = set()
TAIL_LENS = []


def _init_worker(grams, tails, tail_lens):
    global GRAMS, TAILS, TAIL_LENS
    GRAMS = grams
    TAILS = tails
    TAIL_LENS = tail_lens


def scan(part):
    path, start, end = part
    lines, hit_items, hit_tails = 0, set(), set()
    with open(path, "rb") as f:
        f.seek(start)
        if start:
            f.readline()
        while f.tell() <= end:
            line = f.readline()
            if not line:
                break
            s = line.decode().rstrip("\n")
            hit = False
            for n in range(6, N + 1):
                for i in range(len(s) - n + 1):
                    g = s[i : i + n]
                    if g in GRAMS:
                        hit = True
                        hit_items |= GRAMS[g]
            for n in TAIL_LENS:
                for i in range(len(s) - n + 1):
                    if s[i : i + n] in TAILS:
                        hit_tails.add(s[i : i + n])
            lines += hit
    return lines, hit_items, hit_tails


def scan_corpus(corpus_dir, items, tails=()):
    """Scan all non-empty training corpus files in CORPUS_DIR against ITEMS and TAILS.
    Raises ValueError if CORPUS_DIR contains no non-empty training .txt files."""
    files = sorted(
        f
        for f in Path(corpus_dir).glob("*.txt")
        if not f.name.endswith(".dev.txt") and f.stat().st_size > 0
    )
    if not files:
        raise ValueError(f"no non-empty training corpus files in {corpus_dir}")
    grams = {}
    for k, (_, t) in enumerate(items):
        n = min(N, len(t))
        for i in range(len(t) - n + 1):
            grams.setdefault(t[i : i + n], set()).add(k)
    tails_set = set(tails)
    tail_lens = sorted({len(t) for t in tails_set})
    size = 64 << 20
    parts = [
        (f, s, min(s + size, f.stat().st_size))
        for f in files
        for s in range(0, f.stat().st_size, size)
    ]
    lines, hit_items, hit_tails = 0, set(), set()
    # yanglab16 is shared: 16 of its 96 CPUs.
    with mp.Pool(
        16, initializer=_init_worker, initargs=(grams, tails_set, tail_lens)
    ) as pool:
        for n, i, t in pool.imap_unordered(scan, parts):
            lines, hit_items, hit_tails = lines + n, hit_items | i, hit_tails | t
    return lines, hit_items, hit_tails


def main(run):
    dirs = [SETS]
    if DEV_SETS.is_dir():
        dirs.append(DEV_SETS)
    run_dev = Path(run) / "dev"
    if run_dev.is_dir():
        dirs.append(run_dev)
    items, tails = harness(dirs)
    lines, hit_items, hit_tails = scan_corpus(Path(run) / "data/corpus", items, tails)
    print(
        f"corpus lines sharing 10 characters in a row (or a whole short item) with an item: {lines}"
    )
    by_set = {}
    for k in hit_items:
        by_set[items[k][0]] = by_set.get(items[k][0], 0) + 1
    print(
        f"items sharing 10 characters in a row with the corpus: {len(hit_items)} of {len(items)} {by_set}"
    )
    print(
        f"next-word items whose last 4 context characters and the word occur in the corpus: "
        f"{len(hit_tails)} of {len(tails)} distinct (ordinary Chinese, not a leak)"
    )
    return lines


if __name__ == "__main__":
    sys.exit(1 if main(sys.argv[1]) else 0)
