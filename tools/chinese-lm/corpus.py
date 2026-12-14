"""Builds the training corpus from the downloaded sources (SOURCES.md), one text segment per line.

  corpus.py RUN_DIR

Reads RUN_DIR/data/src (fetch.sh) and writes RUN_DIR/data/corpus/SOURCE.txt and SOURCE.dev.txt: the segments
of the documents common.split() puts in train and in dev (an article, a dialogue, a meeting, a message tree;
the dev loss reads them). The test documents aren't read. A segment is a paragraph or a chat turn, in
simplified characters (common.clean), each once: a segment seen before in any source, or in a dev or test
document, isn't written again (#557: through duplicates, dev text was training text).

The harness's text stays out (android/test/chinese-lm):
- its sets come from the test and dev documents, and from the 600 newest Wikinews articles (the test and dev
  sets' 200 and 400), which are dev or not read;
- any training line, from any source, that shares 10 characters in a row with a test or dev item (its context
  and target), or holds a whole item of 6 to 9 characters, is dropped. overlap.py checks the corpus again.
"""

import multiprocessing as mp
import sys
from pathlib import Path

sys.path.insert(
    0, str(Path(__file__).resolve().parent)
)  # python -I leaves the script's folder out
import common
import pyarrow.parquet as pq

SETS = Path(__file__).resolve().parents[2] / "android/test/chinese-lm/sets"
DEV_SETS = Path(__file__).resolve().parents[2] / "android/test/chinese-lm/dev"
N = 10
# yanglab16 is shared and its disk is the NAS: few workers keep within a small share of its CPUs and I/O.
WORKERS = 12

grams = whole = None


def items(run):
    """The test and dev items' text: context and target, as typed into one field."""
    out = []
    dirs = [SETS]
    if DEV_SETS.is_dir():
        dirs.append(DEV_SETS)
    run_dev = Path(run) / "dev"
    if run_dev.is_dir():
        dirs.append(run_dev)
    for d in dirs:
        for f in sorted(d.glob("*.tsv")):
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
                if full:
                    out.append(full)
                if "\n" in ctx_unesc:
                    for seg in (ctx_unesc + target).split("\n"):
                        if len(seg) >= N:
                            out.append(seg)
    return out


def init(run):
    global grams, whole
    texts = items(run)
    grams = {t[i : i + N] for t in texts for i in range(len(t) - N + 1)}
    whole = {t for t in texts if 6 <= len(t) < N}


def leaks(s):
    return any(
        s[i : i + n] in (grams if n == N else whole)
        for n in range(6, N + 1)
        for i in range(len(s) - n + 1)
    )


def segments(doc):
    """A document's (split, its texts) as its kept segments: train's without the harness's items."""
    split, texts, min_len = doc
    out = []
    for t in texts:
        t = common.clean(t)
        if t and len(t) >= min_len and (split != "train" or not leaks(t)):
            out.append(t)
    return split, out


def wikimedia_page(arg):
    name, page = arg
    key, texts = common.wiki_page(page)
    return (
        segments((common.split(name, key), texts, 10))
        if key is not None
        else ("train", [])
    )


def wiki_part(part):
    path, group = part
    t = pq.ParquetFile(path).read_row_group(group, columns=["id", "text"])
    return [
        segments((common.split("wikipedia", i), text.split("\n"), 10))
        for i, text in zip(t.column(0).to_pylist(), t.column(1).to_pylist())
    ]


class Writer:
    """Writes each source's train and dev segments, each segment once over all of them, none that a dev or
    test document holds (HELD) in training."""

    def __init__(self, corpus, held):
        self.corpus, self.held, self.seen = corpus, held, set()

    def write(self, name, docs):
        with (
            open(self.corpus / f"{name}.txt", "w", encoding="utf-8") as t,
            open(self.corpus / f"{name}.dev.txt", "w", encoding="utf-8") as d,
        ):
            n = {"train": 0, "dev": 0, "dup": 0}
            for split, segs in docs:
                if split == "test":
                    continue
                for s in segs:
                    h = hash(s)
                    if h in self.seen or (split == "train" and h in self.held):
                        n["dup"] += 1
                        continue
                    self.seen.add(h)
                    (t if split == "train" else d).write(s + "\n")
                    n[split] += 1
        print(
            f"{name}: {n['train']} train lines, {n['dev']} dev lines, {n['dup']} repeated",
            flush=True,
        )


def write_synthetic(run, writer):
    source = run / "data/src" / f"{common.SYNTHETIC}.tsv"
    train = writer.corpus / f"{common.SYNTHETIC}.txt"
    if not source.is_file():
        train.unlink(missing_ok=True)
        (writer.corpus / f"{common.SYNTHETIC}.dev.txt").unlink(missing_ok=True)
        return
    init(run)
    with source.open(encoding="utf-8") as rows:
        writer.write(
            common.SYNTHETIC,
            (segments(("train", [row.split("\t", 1)[1]], 6)) for row in rows),
        )
    if train.stat().st_size == 0:
        raise ValueError(f"no usable lines in {source}")


def main(run):
    run = Path(run)
    src, corpus = run / "data/src", run / "data/corpus"
    corpus.mkdir(parents=True, exist_ok=True)
    # Remove retired LCCC files if reusing an older run directory so tokenizer.py cannot sample them.
    for retired in ("lccc.txt", "lccc.dev.txt"):
        (corpus / retired).unlink(missing_ok=True)
    news = common.news_split(src)
    assert len(news["test"]) == 200 and len(news["dev"]) == 400
    with mp.Pool(WORKERS, init, (run,)) as pool:
        docs = {
            "wikinews": [(s, ps, 4) for s, arts in news.items() for _, _, ps in arts]
        }
        for source, s, _, turns in common.chat(src):
            docs.setdefault(source, []).append((s, turns, 4))
        docs = {name: pool.map(segments, d, chunksize=64) for name, d in docs.items()}
        held = {
            hash(t)
            for d in docs.values()
            for s, segs in d
            if s != "train"
            for t in segs
        }
        w = Writer(corpus, held)
        for name in ["wikinews", *common.CHAT]:
            w.write(name, docs[name])
        parts = [
            (f, g)
            for f in sorted((src / "wikipedia/20231101.zh").glob("*.parquet"))
            for g in range(pq.ParquetFile(f).num_row_groups)
        ]
        w.write("wikipedia", (d for part in pool.imap(wiki_part, parts) for d in part))
        # Last, so the files above stay as they were without them.
        for name in common.WIKIS:
            pages = common.wiki_pages(
                src / f"wikimisc/zh{name}-20261101-pages-articles.xml.bz2"
            )
            w.write(
                name,
                pool.imap(wikimedia_page, ((name, p) for p in pages), chunksize=64),
            )
        write_synthetic(run, w)


if __name__ == "__main__":
    main(sys.argv[1])
