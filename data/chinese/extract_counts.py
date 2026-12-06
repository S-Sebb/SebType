#!/usr/bin/env python3
# SebType Chinese corpus unigram/bigram extractor for zh.dict (#564). Apache-2.0, SebType.
"""Extract leakage-checked train-split unigram/bigram counts and domain-balanced probabilities.

Reads train-split *.txt files produced by tools/chinese-lm/corpus.py (excluding *.dev.txt and
classical wikisource.txt), verifies zero overlap against android/test/chinese-lm/sets/ (and any
--dev-dir) via tools/chinese-lm/overlap.py, counts raw unigrams and bigrams with jieba (HMM=False),
and writes a deterministic 4-column TSV separating true unweighted raw counts from normalized
domain-balanced mixture probabilities:

    U<TAB>word<TAB>raw_count<TAB>mix_prob
    B<TAB>w1<TAB>w2<TAB>raw_count<TAB>mix_prob

Keeping raw_count and mix_prob separate lets data/chinese/build.py apply count cutoffs, PMI checks,
and absolute discounting on true raw counts while ranking vocabulary by domain-balanced probability.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import multiprocessing as mp
import pickle
import subprocess
import sys
import time
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]

# Normalized domain weights across non-LCCC train-split corpora (sum = 1.0 over present sources).
# Chat/spoken ~35%, news ~20%, encyclopedia/general prose ~45%.
DEFAULT_WEIGHTS: dict[str, float] = {
    "meetings": 0.12,
    "hundredcv": 0.12,
    "tatoeba": 0.04,
    "kdconv": 0.03,
    "oasst2": 0.04,
    "wikinews": 0.20,
    "wikipedia": 0.35,
    "wikibooks": 0.04,
    "wikiquote": 0.03,
    "wikivoyage": 0.03,
}

EXCLUDED_STEMS = {"wikisource", "synthetic-colloquial"}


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


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _count_chunk(args: tuple[str, int, int, str | None]) -> tuple[Counter, Counter]:
    import jieba

    jieba.setLogLevel(60)
    path, start, end, jieba_dict = args
    if jieba_dict:
        jieba.set_dictionary(jieba_dict)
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
            for tok in jieba.cut(line, HMM=False):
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
) -> tuple[Counter, Counter]:
    size = path.stat().st_size
    if size == 0:
        return Counter(), Counter()
    n_chunks = max(1, min(workers, size // (2 << 20) + 1))
    step = size // n_chunks
    tasks = [
        (str(path), i * step, (i + 1) * step if i + 1 < n_chunks else size, jieba_dict)
        for i in range(n_chunks)
    ]
    if len(tasks) == 1:
        return _count_chunk(tasks[0])
    uni: Counter[str] = Counter()
    bi: Counter[tuple[str, str]] = Counter()
    with mp.Pool(len(tasks)) as pool:
        for u, b in pool.map(_count_chunk, tasks):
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
        "--per-source-cache",
        type=Path,
        default=None,
        help="Optional cache dir for per-source .pkl counts",
    )
    ap.add_argument(
        "--jieba-dict", type=Path, default=None, help="Optional pinned jieba dict.txt"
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

    if args.per_source_cache:
        args.per_source_cache.mkdir(parents=True, exist_ok=True)

    raw_uni: Counter[str] = Counter()
    raw_bi: Counter[tuple[str, str]] = Counter()
    mix_uni: dict[str, float] = {}
    mix_bi: dict[tuple[str, str], float] = {}
    source_meta: dict[str, dict] = {}

    jieba_dict = str(args.jieba_dict.resolve()) if args.jieba_dict else None
    import jieba as _jieba_meta

    jieba_version = getattr(_jieba_meta, "__version__", "unknown")
    jieba_dict_sha = sha256_file(args.jieba_dict) if args.jieba_dict else "bundled"
    extractor_sha = sha256_file(Path(__file__).resolve())

    for path in corpus_files:
        name = path.stem
        w = norm_w[name]
        if w <= 0:
            continue
        src_sha = sha256_file(path)
        cache_meta = (src_sha, extractor_sha, jieba_dict_sha, jieba_version)
        cache_tag = hashlib.sha256("|".join(cache_meta).encode("utf-8")).hexdigest()[
            :16
        ]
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
            f"  {name:12s}: norm_w={w:.4f}, raw_uni={int(tot_u):11,}, uniq_u={len(uni):8,}, uniq_b={len(bi):9,}",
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
        raw_bi.update(bi)
        inv_u = w / tot_u
        for k, v in uni.items():
            mix_uni[k] = mix_uni.get(k, 0.0) + v * inv_u
        inv_b = w / tot_b
        for k, v in bi.items():
            mix_bi[k] = mix_bi.get(k, 0.0) + v * inv_b

    args.out.parent.mkdir(parents=True, exist_ok=True)
    n_u = n_b = 0
    with open(args.out, "w", encoding="utf-8") as f:
        # Sort deterministically by (-mix_prob, -raw_cnt, word)
        for k in sorted(mix_uni.keys(), key=lambda x: (-mix_uni[x], -raw_uni[x], x)):
            rc = raw_uni[k]
            if len(k) == 1 or rc >= 2:
                f.write(f"U\t{k}\t{rc}\t{mix_uni[k]:.10e}\n")
                n_u += 1
        kept_bi = [
            (mix_bi[k], raw_bi[k], k) for k in mix_bi if raw_bi[k] >= args.min_bi_raw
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
            "overlap": overlap_info,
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
        args.record.write_text(
            json.dumps(rec, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
        )
        print(f"Wrote provenance record to {args.record}", flush=True)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
