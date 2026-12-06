"""Checks that SebType's Japanese training corpus has ZERO overlap with all held-out test sets
(android/test/japanese-lm/sets/*.tsv), dev sets (RUN_DIR/dev/*.tsv), and held-out dev/test
paragraphs (including Wikipedia & Wikimedia dumps).

  overlap.py RUN_DIR [--audit-sources]
  overlap.py --dedup-dev RUN_DIR

Checks every training manifest file (common.SOURCES) in RUN_DIR/data/corpus:
1. Exact >=10-char substring overlap with any non-formulaic test/dev item (context + target,
   excluding mozc-words.tsv and single-word formulaic greetings) -> MUST BE 0 (else exits 1).
2. Normalized (punctuation-stripped, common.norm_dedup_key) match against any >=6-char clause
   target in sent-*/long-*/romaji-variants/typo -> MUST BE 0 (else exits 1).
3. Exact / normalized paragraph overlap against *.dev.txt (and with --audit-sources, against
   all held-out dev+test Wikipedia and Wikimedia paragraphs) -> MUST BE 0 (else exits 1).
4. Next-word tail overlap (last 4 chars of context + target): reported for reference only.
"""

import multiprocessing as mp
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import common
import corpus as corpus_mod

SETS = Path(__file__).resolve().parents[2] / "android/test/japanese-lm/sets"
N = corpus_mod.N
SKIP_TSV_SUFFIXES = corpus_mod.SKIP_TSV_SUFFIXES
CLAUSE_SET_PREFIXES = corpus_mod.CLAUSE_SET_PREFIXES
is_formulaic_gram = corpus_mod.is_formulaic_gram


def dedup_dev(run_path: Path) -> int:
    """Remove any dev row whose (context, keys, target) tuple already exists in committed sets/."""
    dev_dir = run_path / "dev"
    test_tuples: set[tuple[str, str, str]] = set()
    for f in sorted(SETS.glob("*.tsv")):
        if f.name.endswith(SKIP_TSV_SUFFIXES):
            continue
        for line in f.read_text(encoding="utf-8").splitlines():
            parts = line.split("\t")
            if len(parts) >= 3:
                test_tuples.add((parts[0], parts[1], parts[2]))
    removed = 0
    for f in sorted(dev_dir.glob("dev-*.tsv")):
        if f.name.endswith(SKIP_TSV_SUFFIXES):
            continue
        kept = []
        for line in f.read_text(encoding="utf-8").splitlines():
            parts = line.split("\t")
            if len(parts) >= 3 and (parts[0], parts[1], parts[2]) in test_tuples:
                removed += 1
                continue
            kept.append(line)
        f.write_text("".join(row + "\n" for row in kept), encoding="utf-8")
    print(
        f"dedup-dev: removed {removed} identical (context, keys, target) tuples from {dev_dir}",
        flush=True,
    )
    return removed


def harness(dirs: list[Path]):
    items, norm_items, tails = [], [], set()
    skipped_formulaic = 0
    tsv_count = 0
    for d in dirs:
        if not d.is_dir():
            continue
        for f in sorted(d.glob("*.tsv")):
            if f.name.endswith(SKIP_TSV_SUFFIXES):
                continue
            tsv_count += 1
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
                if len(full) >= N:
                    items.append((f.stem, full))
                if is_clause_set:
                    nk = common.norm_dedup_key(target)
                    if len(nk) >= 6 and not is_formulaic_gram(nk):
                        norm_items.append((f.stem, nk))
                if stem.startswith("next-") and len(ctx) >= 4:
                    tails.add(ctx[-4:] + target)
    return items, norm_items, tails, tsv_count, skipped_formulaic


GRAMS: dict[str, set[int]] = {}
NORMS: dict[str, set[int]] = {}
HELD_KEYS: set[str] = set()
TAILS: set[str] = set()
TAIL_LENS: list[int] = []


def scan(part):
    path, start, end = part
    raw_lines = norm_lines = held_lines = 0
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
            if GRAMS and len(s) >= N:
                for i in range(len(s) - N + 1):
                    g = s[i : i + N]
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
            dk = corpus_mod.dedup_key(s)
            if dk in HELD_KEYS:
                held_lines += 1
            for n in TAIL_LENS:
                for i in range(len(s) - n + 1):
                    if s[i : i + n] in TAILS:
                        hit_tails.add(s[i : i + n])
            raw_lines += raw_hit
            norm_lines += norm_hit
    return raw_lines, norm_lines, held_lines, hit_raw, hit_norm, hit_tails


def scan_corpus(
    corpus_dir: Path,
    items,
    norm_items,
    tails=(),
    held_keys: set[str] | None = None,
    sources: tuple[str, ...] = common.SOURCES,
):
    global GRAMS, NORMS, HELD_KEYS, TAILS, TAIL_LENS
    corpus_dir = Path(corpus_dir)
    files = [
        corpus_dir / f"{name}.txt"
        for name in sources
        if (corpus_dir / f"{name}.txt").is_file()
        and (corpus_dir / f"{name}.txt").stat().st_size > 0
    ]
    if not files:
        raise ValueError(f"no non-empty manifest training corpus files in {corpus_dir}")
    GRAMS = {}
    skipped_grams = set()
    for k, (_, t) in enumerate(items):
        for i in range(len(t) - N + 1):
            g = t[i : i + N]
            if is_formulaic_gram(g):
                skipped_grams.add(g)
            else:
                GRAMS.setdefault(g, set()).add(k)
    NORMS = {}
    for k, (_, nk) in enumerate(norm_items):
        NORMS.setdefault(nk, set()).add(k)
    HELD_KEYS = set(held_keys or ())
    TAILS = set(tails)
    TAIL_LENS = sorted({len(t) for t in TAILS})
    size = 64 << 20
    parts = [
        (f, s, min(s + size, f.stat().st_size))
        for f in files
        for s in range(0, f.stat().st_size, size)
    ]
    raw_lines = norm_lines = held_lines = 0
    hit_raw, hit_norm, hit_tails = set(), set(), set()
    with mp.Pool(16) as pool:
        for rl, nl, hl, hr, hn, ht in pool.imap_unordered(scan, parts):
            raw_lines += rl
            norm_lines += nl
            held_lines += hl
            hit_raw |= hr
            hit_norm |= hn
            hit_tails |= ht
    return raw_lines, norm_lines, held_lines, hit_raw, hit_norm, hit_tails, len(files)


def collect_held_keys(run_path: Path, audit_sources: bool) -> set[str]:
    corpus_dir = run_path / "data/corpus"
    held: set[str] = set()
    for name in common.SOURCES:
        dev_f = corpus_dir / f"{name}.dev.txt"
        if dev_f.is_file():
            with open(dev_f, encoding="utf-8") as fh:
                for line in fh:
                    s = line.rstrip("\n")
                    if s:
                        held.add(corpus_mod.dedup_key(s))
    if audit_sources:
        import pyarrow.parquet as pq

        src = run_path / "data/src"
        parts = [
            (f, g)
            for f in sorted((src / "wikipedia/20231101.ja").glob("*.parquet"))
            for g in range(pq.ParquetFile(f).num_row_groups)
        ]
        with mp.Pool(12) as pool:
            for keys in pool.imap_unordered(corpus_mod.wiki_held_part, parts):
                held.update(keys)
            for name, modern_only in (
                ("wikivoyage", False),
                ("wikibooks", False),
                ("wikisource", True),
            ):
                files = sorted((src / "wikimisc").glob(f"ja{name}-*.xml.bz2"))
                if not files:
                    continue
                pages = common.wiki_pages(files[-1])
                for keys in pool.imap_unordered(
                    corpus_mod.wikimedia_held_page,
                    ((name, p, modern_only) for p in pages),
                    chunksize=64,
                ):
                    held.update(keys)
    return held


def main(argv: list[str]) -> int:
    if argv and argv[0] == "--dedup-dev":
        dedup_dev(Path(argv[1]))
        return 0
    run_path = Path(argv[0])
    audit_sources = "--audit-sources" in argv[1:]
    dev_dir = run_path / "dev"
    if not dev_dir.is_dir() or not list(dev_dir.glob("dev-*.tsv")):
        raise SystemExit(f"overlap.py: missing dev sets in {dev_dir}")
    items, norm_items, tails, tsv_count, skipped_formulaic = harness([SETS, dev_dir])
    held_keys = collect_held_keys(run_path, audit_sources=audit_sources)
    raw_lines, norm_lines, held_lines, hit_raw, hit_norm, hit_tails, n_files = (
        scan_corpus(
            run_path / "data/corpus", items, norm_items, tails, held_keys=held_keys
        )
    )
    by_set_raw: dict[str, int] = {}
    for k in hit_raw:
        by_set_raw[items[k][0]] = by_set_raw.get(items[k][0], 0) + 1
    by_set_norm: dict[str, int] = {}
    for k in hit_norm:
        by_set_norm[norm_items[k][0]] = by_set_norm.get(norm_items[k][0], 0) + 1
    print(
        f"overlap scope: {n_files} train corpus files, {tsv_count} test+dev TSVs "
        f"(mozc-words.tsv skipped, formulaic greeting 10-grams exempt)"
    )
    print(
        f"corpus lines sharing >=10 chars in a row with an item: {raw_lines} "
        f"({len(hit_raw)} of {len(items)} items {by_set_raw})"
    )
    print(
        f"corpus lines matching normalized >=6-char clause target: {norm_lines} "
        f"({len(hit_norm)} of {len(norm_items)} targets {by_set_norm})"
    )
    print(
        f"corpus lines matching held-out paragraphs ({len(held_keys)} keys, "
        f"audit_sources={audit_sources}): {held_lines}"
    )
    print(
        f"next-word items whose last 4 context chars + word occur in corpus: "
        f"{len(hit_tails)} of {len(tails)} distinct (ordinary Japanese, not a leak)"
    )
    return raw_lines + norm_lines + held_lines


if __name__ == "__main__":
    sys.exit(1 if main(sys.argv[1:]) else 0)
