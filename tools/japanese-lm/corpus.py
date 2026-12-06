"""Builds SebType's openly licensed Japanese training & dev corpus (SOURCES.md) and exports
train-split surface/reading unigram and bigram counts for Stage 3's ja.dict blending.

  corpus.py RUN_DIR [--counts-out PATH]

Reads RUN_DIR/data/src and writes RUN_DIR/data/corpus/SOURCE.txt and SOURCE.dev.txt:
- Never reads any test-split document (exact same HELD / split() / news split as
  android/test/japanese-lm/make_sets.py).
- Never includes Japanese Wikiquote.
- Deduplicates segments globally across all sources (raw and punctuation-stripped norm key)
  and ensures no dev/test line ever enters training.
- Drops any training line sharing >= 10 consecutive chars with any item in
  android/test/japanese-lm/sets/*.tsv or RUN_DIR/dev/*.tsv, containing any 6-9 char item
  verbatim, or matching any held-out item's normalized target/clause.
"""

import multiprocessing as mp
import sys
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import common
import pyarrow.parquet as pq

SETS = Path(__file__).resolve().parents[2] / "android/test/japanese-lm/sets"
N = 10
WORKERS = 12
SKIP_TSV_SUFFIXES = ("-credits.tsv", "wikinews-articles.tsv")
CLAUSE_SET_PREFIXES = ("sent-", "long-", "romaji-variants", "typo")

grams = whole = held_norms = None


def harness_items(run: Path) -> tuple[list[str], set[str]]:
    """Return (full_texts, clause_norm_targets) across all committed test sets and RUN_DIR/dev."""
    texts: list[str] = []
    norms: set[str] = set()
    for d in (SETS, Path(run) / "dev"):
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
                if full:
                    texts.append(full)
                if is_clause_set:
                    nk = common.norm_dedup_key(target)
                    if len(nk) >= 6:
                        norms.add(nk)
    return texts, norms


def init(run):
    global grams, whole, held_norms
    texts, norms = harness_items(Path(run))
    grams = {t[i : i + N] for t in texts for i in range(len(t) - N + 1)}
    whole = {t for t in texts if 6 <= len(t) < N}
    held_norms = norms


def leaks(s: str) -> bool:
    for n in range(6, N + 1):
        tbl = grams if n == N else whole
        if not tbl:
            continue
        for i in range(len(s) - n + 1):
            if s[i : i + n] in tbl:
                return True
    nk = common.norm_dedup_key(s)
    if nk in held_norms:
        return True
    for m in common.RE_JA_CLAUSE.finditer(s):
        c = m.group(0)
        if len(c) >= 6 and c in held_norms:
            return True
    return False


def segments(doc):
    """Filter one document's (split, texts, min_len) into clean, leak-free segments."""
    sp, texts, min_len = doc
    out = []
    for t in texts:
        t = common.clean_line(t)
        if t and len(t) >= min_len and (sp != "train" or not leaks(t)):
            out.append(t)
    return sp, out


def dedup_key(s: str) -> str:
    nk = common.norm_dedup_key(s)
    return nk if len(nk) >= 6 else s


def wikimedia_held_page(arg):
    """Extract dedup keys for held-out (dev/test) pages only; skips train pages without parsing wikitext."""
    name, page, modern_only = arg
    ns_m = common.PAGE_NS.search(page)
    if not ns_m or ns_m.group(1) != "0" or "<redirect" in page:
        return []
    pid_m = common.PAGE_ID.search(page)
    if not pid_m or common.split(name, pid_m.group(1)) == "train":
        return []
    _, texts = common.parse_wiki_page(page, modern_only=modern_only)
    return [dedup_key(t) for t in texts if len(t) >= 10]


def wikimedia_page(arg):
    name, page, modern_only = arg
    pid, texts = common.parse_wiki_page(page, modern_only=modern_only)
    if pid is None or not texts:
        return "train", []
    return segments((common.split(name, pid), texts, 10))


def wiki_held_part(part):
    """Extract dedup keys for held-out (dev/test) Wikipedia articles in one row group."""
    path, group = part
    t = pq.ParquetFile(path).read_row_group(group, columns=["id", "text"])
    keys = []
    for i, text in zip(t.column(0).to_pylist(), t.column(1).to_pylist()):
        if common.split("wikipedia", str(i)) == "train":
            continue
        for line in text.split("\n"):
            c = common.clean_line(line)
            if c and len(c) >= 10:
                keys.append(dedup_key(c))
    return keys


def wiki_part(part):
    path, group = part
    t = pq.ParquetFile(path).read_row_group(group, columns=["id", "text"])
    return [
        segments((common.split("wikipedia", str(i)), text.split("\n"), 10))
        for i, text in zip(t.column(0).to_pylist(), t.column(1).to_pylist())
    ]


class Writer:
    """Writes train and dev segments per source, deduplicating globally and excluding held lines."""

    def __init__(self, corpus: Path, held: set[str]):
        self.corpus = corpus
        self.held = held
        self.seen: set[str] = set()

    def write(self, name: str, docs):
        with (
            open(self.corpus / f"{name}.txt", "w", encoding="utf-8") as t,
            open(self.corpus / f"{name}.dev.txt", "w", encoding="utf-8") as d,
        ):
            n = {"train": 0, "dev": 0, "dup": 0}
            for sp, segs in docs:
                if sp == "test":
                    continue
                for s in segs:
                    key = dedup_key(s)
                    if key in self.seen or (sp == "train" and key in self.held):
                        n["dup"] += 1
                        continue
                    self.seen.add(key)
                    (t if sp == "train" else d).write(s + "\n")
                    n[sp] += 1
        print(
            f"{name}: {n['train']} train lines, {n['dev']} dev lines, {n['dup']} repeated/held",
            flush=True,
        )


# --- train-split corpus counts for Stage 3 ja.dict blending ---------------------------------

_count_tok = None


def _count_init():
    global _count_tok
    import sudachipy

    _count_tok = sudachipy.Dictionary().tokenizer()


def _count_chunk(lines: list[str]):
    import sudachipy

    uni: Counter[tuple[str, str]] = Counter()
    bi: Counter[tuple[str, str]] = Counter()
    for line in lines:
        ms = _count_tok.tokenize(line, sudachipy.SplitMode.B)
        prev = None
        for m in ms:
            surf = m.surface()
            if not common.RE_JA_CLAUSE.fullmatch(surf) or len(surf) > 12:
                prev = None
                continue
            rd = common.morpheme_hira(m)
            if not rd or len(rd) > 24:
                prev = None
                continue
            uni[(surf, rd)] += 1
            if prev is not None:
                bi[(prev, surf)] += 1
            prev = surf
    return uni, bi


def export_counts(corpus_dir: Path, out_path: Path, min_uni: int = 2, min_bi: int = 3):
    """Count surface+reading unigrams and surface bigrams strictly over train *.txt files."""
    files = sorted(
        f
        for f in corpus_dir.glob("*.txt")
        if not f.name.endswith(".dev.txt") and f.stat().st_size > 0
    )
    if not files:
        raise ValueError(f"no train corpus files in {corpus_dir}")

    def chunks():
        buf = []
        for f in files:
            with open(f, encoding="utf-8") as fh:
                for line in fh:
                    s = line.strip()
                    if s:
                        buf.append(s)
                        if len(buf) >= 20000:
                            yield buf
                            buf = []
        if buf:
            yield buf

    uni: Counter[tuple[str, str]] = Counter()
    bi: Counter[tuple[str, str]] = Counter()
    with mp.Pool(WORKERS, _count_init) as pool:
        for u, b in pool.imap_unordered(_count_chunk, chunks(), chunksize=1):
            uni.update(u)
            bi.update(b)

    out_path.parent.mkdir(parents=True, exist_ok=True)
    tmp = out_path.with_suffix(".tsv.part")
    n_u = n_b = 0
    with open(tmp, "w", encoding="utf-8") as f:
        for (surf, rd), cnt in sorted(uni.items(), key=lambda x: (-x[1], x[0])):
            if cnt < min_uni:
                break
            f.write(f"U\t{surf}\t{rd}\t{cnt}\n")
            n_u += 1
        for (w1, w2), cnt in sorted(bi.items(), key=lambda x: (-x[1], x[0])):
            if cnt < min_bi:
                break
            f.write(f"B\t{w1}\t{w2}\t{cnt}\n")
            n_b += 1
    tmp.replace(out_path)
    print(
        f"corpus-counts: wrote {n_u} unigrams, {n_b} bigrams to {out_path}", flush=True
    )


def main(args: list[str]):
    run = Path(args[0])
    counts_out = None
    if "--counts-out" in args:
        counts_out = Path(args[args.index("--counts-out") + 1])
    src, corpus = run / "data/src", run / "data/corpus"
    corpus.mkdir(parents=True, exist_ok=True)
    # Guard: never allow wikiquote output to linger if a run dir was reused.
    for forbidden in ("wikiquote.txt", "wikiquote.dev.txt"):
        (corpus / forbidden).unlink(missing_ok=True)

    news = common.load_jawikinews(src / "jawikinews-20261101.xml.bz2")
    assert len(news["test"]) == 200 and len(news["dev"]) == 400, (
        len(news["test"]),
        len(news["dev"]),
    )

    with mp.Pool(WORKERS, init, (run,)) as pool:
        docs = {
            "wikinews": [(s, ps, 4) for s, arts in news.items() for _, _, ps in arts],
            "tatoeba": [(s, ps, 4) for s, ps in common.load_tatoeba(src)],
            "oasst2": [(s, ps, 4) for s, ps in common.load_oasst2(src)],
            "aya": [(s, ps, 4) for s, ps in common.load_aya(src)],
            "aozora": [(s, ps, 6) for s, ps in common.load_aozora(src)],
        }
        docs = {
            name: pool.map(segments, d, chunksize=64) if d else []
            for name, d in docs.items()
        }
        held = {
            dedup_key(t)
            for d in docs.values()
            for s, segs in d
            if s != "train"
            for t in segs
        }
        # Collect held-out (dev/test) paragraph keys from streaming Wikimedia sources before
        # writing any training lines so a paragraph duplicated across train and held-out
        # articles can never leak into training regardless of article order.
        parts = [
            (f, g)
            for f in sorted((src / "wikipedia/20231101.ja").glob("*.parquet"))
            for g in range(pq.ParquetFile(f).num_row_groups)
        ]
        for keys in pool.imap_unordered(wiki_held_part, parts):
            held.update(keys)
        wikimisc_specs = (
            ("wikivoyage", False),
            ("wikibooks", False),
            ("wikisource", True),
        )
        for name, modern_only in wikimisc_specs:
            files = sorted((src / "wikimisc").glob(f"ja{name}-*.xml.bz2"))
            if not files:
                continue
            pages = common.wiki_pages(files[-1])
            for keys in pool.imap_unordered(
                wikimedia_held_page,
                ((name, p, modern_only) for p in pages),
                chunksize=64,
            ):
                held.update(keys)

        w = Writer(corpus, held)
        for name in ("wikinews", "tatoeba", "oasst2", "aya", "aozora"):
            if docs[name]:
                w.write(name, docs[name])

        w.write("wikipedia", (d for part in pool.imap(wiki_part, parts) for d in part))

        # Extra Wikimedia corpora: Wikivoyage, Wikibooks, Wikisource (modern-kana filtered).
        # Japanese Wikiquote is explicitly excluded.
        for name, modern_only in wikimisc_specs:
            files = sorted((src / "wikimisc").glob(f"ja{name}-*.xml.bz2"))
            if not files:
                continue
            pages = common.wiki_pages(files[-1])
            w.write(
                name,
                pool.imap(
                    wikimedia_page,
                    ((name, p, modern_only) for p in pages),
                    chunksize=64,
                ),
            )

    if counts_out is not None:
        export_counts(corpus, counts_out)


if __name__ == "__main__":
    main(sys.argv[1:])
