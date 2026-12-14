"""Builds SebType's openly licensed Japanese training & dev corpus (SOURCES.md) and exports
train-split reading/surface unigram and bigram counts for Stage 3's ja.dict blending.

  corpus.py RUN_DIR                           build clean corpus in RUN_DIR/data/corpus
  corpus.py --counts RUN_DIR OUT_TSV          export train-split counts (run AFTER overlap.py passes)

Reads RUN_DIR/data/src and writes RUN_DIR/data/corpus/SOURCE.txt and SOURCE.dev.txt atomically
from a clean staging directory using the explicit common.SOURCES manifest (never wildcards, never
Japanese Wikiquote):
- Never reads any test-split document into training (exact same HELD / split() / news split as
  android/test/japanese-lm/make_sets.py).
- Collects held-out (dev/test) paragraph keys across ALL 9 sources (including streaming Wikipedia
  and Wikimedia dumps) BEFORE writing any training lines, preventing cross-article duplicate leaks.
- Scrubs any training line sharing >= 10 consecutive chars with any non-formulaic held-out test/dev
  item (excluding mozc-words.tsv and single-word formulaic greetings so everyday Japanese greetings
  and 6-9 char vocabulary words are never wiped out), or matching any >= 6-char normalized held-out
  clause target in sent-*/long-*/romaji-variants/typo.
- Emits counts in data/japanese/build.py's exact format:
    U<TAB>reading_hira<TAB>surface<TAB>count
    B<TAB>prev_surface<TAB>next_surface<TAB>count
"""

import multiprocessing as mp
import shutil
import sys
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import common
import pyarrow.parquet as pq

SETS = Path(__file__).resolve().parents[2] / "android/test/japanese-lm/sets"
N = 10
WORKERS = 12
SKIP_TSV_SUFFIXES = ("-credits.tsv", "wikinews-articles.tsv", "mozc-words.tsv")
CLAUSE_SET_PREFIXES = (
    "sent-",
    "long-",
    "romaji-variants",
    "typo",
    "ctx-long-span",
    "ctx-multiturn",
    "ctx-disambig",
)
# Single-word everyday polite formulas (~9-10 hiragana chars) whose shifted 10-grams (e.g.
# "りがとうございます。" or "、おはようございます") appear inside held-out items' context windows;
# exempting these 6 formulaic greeting 9-grams from raw 10-gram substring scrubbing prevents wiping
# every training sentence containing the greeting, while exact held-out lines stay excluded via
# document splits + held-out paragraph deduplication. For normalized clause targets (held_norms),
# ONLY exact standalone matches to FORMULAIC_EXACT are exempt (not longer sentences containing them).
FORMULAIC_SUBS = (
    "ありがとうございま",
    "りがとうございます",
    "おはようございま",
    "はようございます",
    "よろしくお願いしま",
    "ろしくお願いします",
)
FORMULAIC_EXACT = frozenset(
    {
        "ありがとうございます",
        "おはようございます",
        "よろしくお願いします",
    }
)


def is_formulaic_gram(g: str) -> bool:
    return any(sub in g for sub in FORMULAIC_SUBS)


grams = held_norms = None


def harness_items(run: Path) -> tuple[list[str], set[str]]:
    """Return (full_texts_ge_10, clause_norm_targets) across committed test sets and RUN_DIR/dev."""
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
                ctx_unesc = ctx.replace("\\n", "\n")
                for seg in (ctx_unesc + target).split("\n"):
                    if len(seg) >= N:
                        texts.append(seg)
                if is_clause_set:
                    nk = common.norm_dedup_key(target)
                    if len(nk) >= 6 and nk not in FORMULAIC_EXACT:
                        norms.add(nk)
    return texts, norms


def init(run):
    global grams, held_norms
    texts, norms = harness_items(Path(run))
    grams = {
        t[i : i + N]
        for t in texts
        for i in range(len(t) - N + 1)
        if not is_formulaic_gram(t[i : i + N])
    }
    held_norms = norms


def leaks(s: str) -> bool:
    if grams and len(s) >= N:
        for i in range(len(s) - N + 1):
            if s[i : i + N] in grams:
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
    """Extract (dev_keys, test_keys) for held-out pages only; skips train pages without parsing wikitext."""
    name, page, modern_only = arg
    ns_m = common.PAGE_NS.search(page)
    if not ns_m or ns_m.group(1) != "0" or "<redirect" in page:
        return [], []
    pid_m = common.PAGE_ID.search(page)
    if not pid_m:
        return [], []
    sp = common.split(name, pid_m.group(1))
    if sp == "train":
        return [], []
    _, texts = common.parse_wiki_page(page, modern_only=modern_only)
    keys = [dedup_key(t) for t in texts if len(t) >= 10]
    return (keys, []) if sp == "dev" else ([], keys)


def wikimedia_page(arg):
    name, page, modern_only = arg
    pid, texts = common.parse_wiki_page(page, modern_only=modern_only)
    if pid is None or not texts:
        return "train", []
    return segments((common.split(name, pid), texts, 10))


def wiki_held_part(part):
    """Extract (dev_keys, test_keys) for held-out Wikipedia articles in one row group."""
    path, group = part
    t = pq.ParquetFile(path).read_row_group(group, columns=["id", "text"])
    dev_keys, test_keys = [], []
    for i, text in zip(t.column(0).to_pylist(), t.column(1).to_pylist()):
        sp = common.split("wikipedia", str(i))
        if sp == "train":
            continue
        dst = dev_keys if sp == "dev" else test_keys
        for line in text.split("\n"):
            c = common.clean_line(line)
            if c and len(c) >= 10:
                dst.append(dedup_key(c))
    return dev_keys, test_keys


def wiki_part(part):
    path, group = part
    t = pq.ParquetFile(path).read_row_group(group, columns=["id", "text"])
    return [
        segments((common.split("wikipedia", str(i)), text.split("\n"), 10))
        for i, text in zip(t.column(0).to_pylist(), t.column(1).to_pylist())
    ]


class Writer:
    """Writes train and dev segments per source, deduplicating globally and excluding held lines.

    HELD_DEV keys are excluded from train; HELD_TEST keys are excluded from BOTH train and dev so
    held-out test paragraphs never enter dev_loss evaluation either.
    """

    def __init__(
        self,
        corpus: Path,
        held_dev: set[str],
        held_test: set[str] | None = None,
    ):
        self.corpus = corpus
        self.held_dev = held_dev
        self.held_test = set(held_test) if held_test is not None else set()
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
                    if (
                        key in self.seen
                        or key in self.held_test
                        or (sp == "train" and key in self.held_dev)
                    ):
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
            uni[(rd, surf)] += 1
            if prev is not None:
                bi[(prev, surf)] += 1
            prev = surf
    return uni, bi


def export_counts(
    corpus_dir: Path,
    out_path: Path,
    min_uni: int = 2,
    min_bi: int = 3,
    sources: tuple[str, ...] = common.SOURCES,
):
    """Count (reading, surface) unigrams and surface bigrams strictly over train manifest files.

    Output format matches data/japanese/build.py load_corpus_counts():
      U<TAB>reading_hira<TAB>surface<TAB>count
      B<TAB>prev_surface<TAB>next_surface<TAB>count
    """
    files = [
        corpus_dir / f"{name}.txt"
        for name in sources
        if (corpus_dir / f"{name}.txt").is_file()
        and (corpus_dir / f"{name}.txt").stat().st_size > 0
    ]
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
        for (rd, surf), cnt in sorted(uni.items(), key=lambda x: (-x[1], x[0])):
            if cnt < min_uni:
                break
            f.write(f"U\t{rd}\t{surf}\t{cnt}\n")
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


def build_corpus(run: Path):
    src = run / "data/src"
    corpus = run / "data/corpus"
    staging = run / "data/corpus.part"
    if staging.exists():
        shutil.rmtree(staging)
    staging.mkdir(parents=True, exist_ok=True)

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
        held_dev = {
            dedup_key(t)
            for d in docs.values()
            for s, segs in d
            if s == "dev"
            for t in segs
        }
        held_test = {
            dedup_key(t)
            for d in docs.values()
            for s, segs in d
            if s == "test"
            for t in segs
        }
        # Collect held-out (dev/test) paragraph keys from streaming Wikimedia sources BEFORE
        # writing any lines so cross-article duplicates never enter train (dev+test) or dev (test).
        parts = [
            (f, g)
            for f in sorted((src / "wikipedia/20231101.ja").glob("*.parquet"))
            for g in range(pq.ParquetFile(f).num_row_groups)
        ]
        for dk, tk in pool.imap_unordered(wiki_held_part, parts):
            held_dev.update(dk)
            held_test.update(tk)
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
            for dk, tk in pool.imap_unordered(
                wikimedia_held_page,
                ((name, p, modern_only) for p in pages),
                chunksize=64,
            ):
                held_dev.update(dk)
                held_test.update(tk)
        print(
            f"held-out paragraph keys collected across all sources: dev={len(held_dev)}, test={len(held_test)}",
            flush=True,
        )

        w = Writer(staging, held_dev, held_test)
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

    if corpus.exists():
        shutil.rmtree(corpus)
    staging.rename(corpus)


def main(args: list[str]):
    if args and args[0] == "--counts":
        run, out_path = Path(args[1]), Path(args[2])
        export_counts(run / "data/corpus", out_path)
        return
    run = Path(args[0])
    build_corpus(run)
    if "--counts-out" in args:
        counts_out = Path(args[args.index("--counts-out") + 1])
        export_counts(run / "data/corpus", counts_out)


if __name__ == "__main__":
    main(sys.argv[1:])
