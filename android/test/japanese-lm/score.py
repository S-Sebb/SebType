"""Scores the Japanese harness's results (#565).

score.py OUT_DIR [SETS_DIR]         summary.json of one run (bench.sh's STACK.SET.tsv and .keys files;
                                    sets in SETS_DIR, default sets/)
score.py --compare RUN1 RUN2        exit 1 unless every item's results are byte-for-byte equal and
                                    latencies (key_ms, convert_ms, next_ms) p50/p95 are within 25 %
score.py --table RUN1 RUN2          Markdown report table: run 1, with run 2's latencies in brackets
score.py --bar SUMMARY [CAND BASE]  exit 1 unless candidate stack (default ja-core) meets the quality bar
                                    against baseline (default ref, else mozc-pc/mozc-touch) and reported.tsv
"""

import difflib
import json
import sys
from pathlib import Path

SETS = Path(__file__).resolve().parent / "sets"
STACKS = {
    "mozc-pc": "Mozc (PC: romaji + Space)",
    "mozc-touch": "Mozc (Touch: mixed + zero-query)",
    "ja-core": "SebType's 日本語 (core/)",
    "ref": "Reference 日本語 (default branch)",
}

# Page size of SebType's candidate box (#565 / Decisions #2: 6 candidates per page).
PAGE_SIZE = 6

# Latency comparison tolerance: 25 % relative tolerance with a 0.05 ms absolute jitter floor for
# sub-millisecond operations so OS scheduling jitter of a few microseconds does not cause false fails.
LATENCY_REL_TOL = 0.25
LATENCY_FLOOR_MS = 0.05


def pct(n: float, d: float) -> float:
    return round(100.0 * n / d, 1) if d else 0.0


def levenshtein(a: str, b: str) -> int:
    """Character-level Levenshtein edit distance."""
    if a == b:
        return 0
    if not a:
        return len(b)
    if not b:
        return len(a)
    if len(a) < len(b):
        a, b = b, a
    prev = list(range(len(b) + 1))
    for i, ca in enumerate(a, 1):
        curr = [i] + [0] * len(b)
        for j, cb in enumerate(b, 1):
            cost = 0 if ca == cb else 1
            curr[j] = min(prev[j] + 1, curr[j - 1] + 1, prev[j - 1] + cost)
        prev = curr
    return prev[-1]


def morphemes_right(target: str, morphemes: list[str], top1: str) -> int:
    """Count of target morphemes matched verbatim as a single contiguous span in top1."""
    blocks = [
        (b.a, b.a + b.size)
        for b in difflib.SequenceMatcher(
            None, target, top1, autojunk=False
        ).get_matching_blocks()
        if b.size > 0
    ]
    right, at = 0, 0
    for m in morphemes:
        end = at + len(m)
        if m and any(lo <= at and end <= hi for lo, hi in blocks):
            right += 1
        at = end
    return right


def percentile(xs: list[float], p: float) -> float | None:
    if not xs:
        return None
    s = sorted(xs)
    return round(s[min(len(s) - 1, int(len(s) * p))] / 1000.0, 2)


def latency_pair(xs: list[float]) -> list[float] | None:
    if not xs:
        return None
    return [percentile(xs, 0.5), percentile(xs, 0.95)]


def parse_keys_file(path: Path) -> tuple[list[float], list[float], list[float], int]:
    """Parse jabench's OUT.keys file into (key_us, convert_us, next_us, rss_kb)."""
    keys, converts, nxts, rss = [], [], [], 0
    for line in path.read_text(encoding="utf-8").splitlines():
        parts = line.split()
        if len(parts) != 2:
            continue
        tag, val = parts
        if tag == "key":
            keys.append(float(val))
        elif tag == "convert":
            converts.append(float(val))
        elif tag == "next":
            nxts.append(float(val))
        elif tag == "rss_kb":
            rss = max(rss, int(val))
    return keys, converts, nxts, rss


def summarise(out: str | Path, sets: str | Path = SETS) -> dict:
    out, sets = Path(out), Path(sets)
    summary = {}
    for stack in STACKS:
        files = sorted(out.glob(f"{stack}.*.tsv"))
        if not files:
            continue
        s = summary[stack] = {}
        keys, converts, nxts, rss = [], [], [], 0
        for f in files:
            name = f.stem.split(".", 1)[1]
            kind = name.removeprefix("dev-")
            items = [
                l.split("\t")
                for l in (sets / f"{name}.tsv").read_text(encoding="utf-8").splitlines()
                if l
            ]
            rows = [
                l.split("\t") for l in f.read_text(encoding="utf-8").splitlines() if l
            ]
            assert len(rows) == len(items), f"{f}: {len(rows)} of {len(items)} items"
            ranks = [int(r[0]) for r in rows]
            n = len(ranks)

            # Character Error Rate (CER %) of top-1 candidate vs target
            edits = 0
            chars = 0
            for it, r in zip(items, rows):
                tgt = it[2]
                top1 = r[3].split("|")[0] if len(r) > 3 and r[3] else ""
                edits += levenshtein(tgt, top1)
                chars += len(tgt)

            m = {
                "items": n,
                "top1": pct(sum(r == 0 for r in ranks), n),
                "top3": pct(sum(0 <= r < 3 for r in ranks), n),
                "page1": pct(sum(0 <= r < PAGE_SIZE for r in ranks), n),
                "cer": round(100.0 * edits / chars, 2) if chars else 0.0,
            }

            if kind.startswith(("sent-", "long-")):
                total_m = right_m = short = 0
                for it, r in zip(items, rows):
                    top1 = r[3].split("|")[0] if len(r) > 3 and r[3] else ""
                    short += len(top1) < len(it[2])
                    if len(it) > 3 and it[3]:
                        morphemes = it[3].split(" ")
                        total_m += len(morphemes)
                        right_m += morphemes_right(it[2], morphemes, top1)
                if total_m:
                    m["morpheme_acc"] = pct(right_m, total_m)
                m["short"] = pct(short, n)

            if kind in ("romaji-variants", "typo"):
                kinds: dict[str, list[bool]] = {}
                for it, r in zip(items, ranks):
                    k = it[3].split(":")[0] if len(it) > 3 and it[3] else "other"
                    kinds.setdefault(k, []).append(r == 0)
                m["top1_by_kind"] = {
                    k: pct(sum(v), len(v)) for k, v in sorted(kinds.items())
                }

            s[name] = m
            kf = out / f"{f.name}.keys"
            if kf.is_file():
                k_us, c_us, n_us, r_kb = parse_keys_file(kf)
                keys.extend(k_us)
                converts.extend(c_us)
                nxts.extend(n_us)
                rss = max(rss, r_kb)

        s["key_ms"] = latency_pair(keys)
        s["convert_ms"] = latency_pair(converts)
        s["next_ms"] = latency_pair(nxts)
        s["rss_mb"] = round(rss / 1024)
    return summary


def latency_within_tol(x: float | None, y: float | None) -> bool:
    if x is None and y is None:
        return True
    if x is None or y is None:
        return False
    if x == 0.0 and y == 0.0:
        return True
    limit = max(LATENCY_REL_TOL * max(x, y), LATENCY_FLOOR_MS)
    return abs(x - y) <= limit


def compare(a: str | Path, b: str | Path) -> int:
    """Verify byte-for-byte identical per-item outputs and p50/p95 latencies within 25 %."""
    da, db = Path(a).parent, Path(b).parent
    sa, sb = (
        json.loads(Path(a).read_text(encoding="utf-8")),
        json.loads(Path(b).read_text(encoding="utf-8")),
    )
    for d, s in ((da, sa), (db, sb)):
        for st, m in s.items():
            for name, v in m.items():
                if not isinstance(v, dict):
                    continue
                f = d / f"{st}.{name}.tsv"
                if (
                    not f.exists()
                    or len(f.read_text(encoding="utf-8").splitlines()) != v["items"]
                ):
                    print(f"{f}: missing or not {v['items']} items")
                    return 1

    fa = sorted(f.name for f in da.glob("*.*.tsv"))
    if not fa or fa != sorted(f.name for f in db.glob("*.*.tsv")):
        print("the runs have different or no sets")
        return 1

    diff = []
    for name in fa:
        ba = (da / name).read_bytes()
        bb = (db / name).read_bytes()
        if ba != bb:
            ra = ba.decode("utf-8").splitlines()
            rb = bb.decode("utf-8").splitlines()
            item_diffs = [
                f"{name} item {i}" for i, (x, y) in enumerate(zip(ra, rb)) if x != y
            ]
            if len(ra) != len(rb):
                item_diffs.append(f"{name}: {len(ra)} vs {len(rb)} items")
            diff += item_diffs or [f"{name}: raw bytes differ (e.g. line endings)"]
    if diff:
        print(f"{len(diff)} items differ between the runs: " + ", ".join(diff[:5]))
        return 1

    for st in sa:
        for metric in ("key_ms", "convert_ms", "next_ms"):
            va, vb = sa[st].get(metric), sb[st].get(metric)
            if va is None and vb is None:
                continue
            if va is None or vb is None:
                print(f"{st}: {metric} {va} vs {vb}")
                return 1
            for p, (x, y) in zip(("p50", "p95"), zip(va, vb)):
                if not latency_within_tol(x, y):
                    print(f"{st}: {metric} {p} {x} vs {y} ms")
                    return 1

    print("every item's results equal (0 diffs), latencies p50 and p95 within 25 %")
    return 0


def table(a: str | Path, b: str | Path) -> str:
    sa = json.loads(Path(a).read_text(encoding="utf-8"))
    sb = json.loads(Path(b).read_text(encoding="utf-8"))
    stacks = [s for s in STACKS if s in sa]
    if not stacks:
        raise SystemExit("no known stacks in summary")
    s0 = stacks[0]
    rows = []

    def any_stack(name: str) -> str | None:
        return next((s for s in stacks if name in sa[s]), None)

    def cell(s: str, name: str, fmt) -> str:
        return fmt(sa[s][name]) if name in sa[s] else "—"

    def fmt_lat(s: str, metric: str) -> str:
        va, vb = sa[s].get(metric), sb[s].get(metric)
        if va is None:
            return "—"
        r2 = f" ({vb[0]} / {vb[1]})" if vb is not None else ""
        return f"{va[0]} / {va[1]}{r2}"

    def row(label: str, fn):
        rows.append(f"| {label} | " + " | ".join(fn(s) for s in stacks) + " |")

    for src in ("chat", "news"):
        name = f"sent-{src}"
        ref_s = any_stack(name)
        if not ref_s:
            continue
        n = sa[ref_s][name]["items"]
        row(
            f"Sentence top-1 / top-3* / page-1* ({src}, {n})",
            lambda s, nm=name: cell(
                s, nm, lambda m: f"{m['top1']} / {m['top3']} / {m['page1']} %"
            ),
        )
        row(
            f"… morpheme acc / CER / short ({src})",
            lambda s, nm=name: cell(
                s,
                nm,
                lambda m: (
                    f"{m.get('morpheme_acc', 0.0)} % / {m['cer']} % / {m.get('short', 0.0)} %"
                ),
            ),
        )

    for src in ("chat", "news"):
        name = f"long-{src}"
        ref_s = any_stack(name)
        if not ref_s:
            continue
        n = sa[ref_s][name]["items"]
        row(
            f"Long sentence top-1 / morpheme acc / CER / short (25-55 chars, {src}, {n})",
            lambda s, nm=name: cell(
                s,
                nm,
                lambda m: (
                    f"{m['top1']} % / {m.get('morpheme_acc', 0.0)} % / "
                    f"{m['cer']} % / {m.get('short', 0.0)} %"
                ),
            ),
        )

    for src in ("chat", "news"):
        name = f"predict-{src}"
        ref_s = any_stack(name)
        if not ref_s:
            continue
        n = sa[ref_s][name]["items"]
        row(
            f"Prefix prediction top-1 / top-3 / page-1 (2-5 mora, {src}, {n})",
            lambda s, nm=name: cell(
                s, nm, lambda m: f"{m['top1']} / {m['top3']} / {m['page1']} %"
            ),
        )

    for src in ("chat", "news"):
        name = f"next-{src}"
        ref_s = any_stack(name)
        if not ref_s:
            continue
        n = sa[ref_s][name]["items"]
        row(
            f"Next word top-1 / top-3 / page-1 (zero-query, {src}, {n})",
            lambda s, nm=name: cell(
                s, nm, lambda m: f"{m['top1']} / {m['top3']} / {m['page1']} %"
            ),
        )

    for name, title in (
        ("katakana-loanword", "Katakana loanwords top-1 / top-3 / page-1 / CER"),
        ("proper-nouns", "Proper nouns top-1 / top-3 / page-1 / CER"),
        ("hiragana-stay", "Hiragana-stay top-1 / top-3 / page-1 / CER"),
    ):
        ref_s = any_stack(name)
        if not ref_s:
            continue
        n = sa[ref_s][name]["items"]
        row(
            f"{title} ({n})",
            lambda s, nm=name: cell(
                s,
                nm,
                lambda m: f"{m['top1']} / {m['top3']} / {m['page1']} % ({m['cer']} %)",
            ),
        )

    for name, title in (
        ("romaji-variants", "Romaji variants top-1 / top-3 / page-1"),
        ("typo", "Typo correction top-1 / top-3 / page-1"),
    ):
        ref_s = any_stack(name)
        if not ref_s:
            continue
        n = sa[ref_s][name]["items"]
        row(
            f"{title} ({n})",
            lambda s, nm=name: cell(
                s, nm, lambda m: f"{m['top1']} / {m['top3']} / {m['page1']} %"
            ),
        )
        for k in sa[ref_s][name].get("top1_by_kind", {}):
            row(
                f"… top-1, {k}",
                lambda s, nm=name, kk=k: cell(
                    s, nm, lambda m, kkk=kk: f"{m['top1_by_kind'][kkk]} %"
                ),
            )

    ref_mw = any_stack("mozc-words")
    if ref_mw:
        n = sa[ref_mw]["mozc-words"]["items"]
        row(
            f"Mozc sanity words top-1 / top-3 / page-1 ({n})",
            lambda s: cell(
                s,
                "mozc-words",
                lambda m: f"{m['top1']} / {m['top3']} / {m['page1']} %",
            ),
        )

    row(
        "Per key, ms p50 / p95 (run 2 in brackets)",
        lambda s: fmt_lat(s, "key_ms"),
    )
    row(
        "Space convert, ms p50 / p95 (run 2 in brackets)",
        lambda s: fmt_lat(s, "convert_ms"),
    )
    row(
        "Zero-query next-word, ms p50 / p95 (run 2 in brackets)",
        lambda s: fmt_lat(s, "next_ms"),
    )
    row("Peak RSS (VmHWM)", lambda s: f"{sa[s]['rss_mb']} MB")

    head = "| Measure (set, items) | " + " | ".join(STACKS[s] for s in stacks) + " |"
    note = (
        "\n*In PC mode, multi-segment top-3 / page-1 alternatives vary only the focused first segment. "
        "Zero-query next-word commits the immediately preceding morpheme via romaji + candidate selection."
    )
    md = "\n".join([head, "|---|" + "---|" * len(stacks)] + rows) + note
    print(md)
    return md


# Quality bar for Stage 3 gating (ja-core vs ref / mozc-pc / mozc-touch, mirroring chinese-lm #557).
BAR_POINTS = 2.0
BAR_TIME = 1.25
BAR_PC_SETS = [
    "sent-chat",
    "sent-news",
    "long-chat",
    "long-news",
    "katakana-loanword",
    "proper-nouns",
    "hiragana-stay",
    "romaji-variants",
    "typo",
    "mozc-words",
]
BAR_PREDICT_SETS = ["predict-chat", "predict-news"]
BAR_NEXT_SETS = ["next-chat", "next-news"]


def bar(path: str | Path, cand: str | None = None, base: str | None = None) -> bool:
    summary = json.loads(Path(path).read_text(encoding="utf-8"))
    if cand is None:
        cand = "ja-core"
    if base is None:
        base = "ref" if "ref" in summary else "mozc-pc"

    if cand not in summary:
        print(f"FAIL bar: candidate stack {cand!r} missing from summary")
        return False
    if base not in summary:
        print(f"FAIL bar: baseline stack {base!r} missing from summary")
        return False
    if cand == base:
        print(
            f"FAIL bar: candidate and baseline stack must be distinct (both {cand!r})"
        )
        return False

    ours = summary[cand]
    ref_pc = summary[base]
    ref_touch = summary.get("mozc-touch", ref_pc)
    # Issue #565: ships only if it at least matches Mozc (0 pts slack); allow BAR_POINTS slack only
    # when gating against a previous model of the same engine (ref).
    slack = 0.0 if base.startswith("mozc-") else BAR_POINTS

    ok = True
    checks = []
    for name in BAR_PC_SETS:
        if name not in ref_pc:
            continue
        if name not in ours:
            print(f"FAIL {name} missing from {cand}")
            ok = False
            continue
        for k in ("top1", "top3"):
            checks.append(
                (
                    f"{name} {k} >= {base} - {slack}",
                    ours[name][k],
                    max(0.0, ref_pc[name][k] - slack),
                    1,
                )
            )
    for name in BAR_PREDICT_SETS:
        if name not in ref_touch:
            continue
        if name not in ours:
            print(f"FAIL {name} missing from {cand}")
            ok = False
            continue
        for k in ("top1", "top3"):
            checks.append(
                (
                    f"{name} {k} >= touch - {slack}",
                    ours[name][k],
                    max(0.0, ref_touch[name][k] - slack),
                    1,
                )
            )
    for name in BAR_NEXT_SETS:
        if name not in ref_touch:
            continue
        if name not in ours:
            print(f"FAIL {name} missing from {cand}")
            ok = False
            continue
        checks.append(
            (
                f"{name} top3 >= touch - {slack}",
                ours[name]["top3"],
                max(0.0, ref_touch[name]["top3"] - slack),
                1,
            )
        )
    # Gate key_ms against the protocol-matching Mozc stack (touch if cand has no Space convert_ms),
    # convert_ms against base (ref/mozc-pc), and next_ms against touch (ref/mozc-touch).
    key_ref = (
        ref_touch
        if (ours.get("convert_ms") is None and ref_touch is not ref_pc)
        else ref_pc
    )
    key_label = "touch" if key_ref is not ref_pc else base
    latency_refs = (
        ("key_ms", key_ref, key_label),
        ("convert_ms", ref_pc, base),
        ("next_ms", ref_touch, "touch" if ref_touch is not ref_pc else base),
    )
    for k, ref_stack, ref_label in latency_refs:
        ours_v = ours.get(k)
        base_v = ref_stack.get(k)
        if base_v is not None and base_v[1] > 0:
            if ours_v is None:
                print(f"FAIL {k} missing from {cand}")
                ok = False
                continue
            limit = max(
                round(base_v[1] * BAR_TIME, 2),
                round(base_v[1] + LATENCY_FLOOR_MS, 2),
            )
            checks.append(
                (f"{k} p95 <= {ref_label} x {BAR_TIME}", ours_v[1], limit, -1)
            )

    if not checks:
        print("FAIL bar: no comparable sets or latency metrics found")
        return False

    for label, value, limit, sign in checks:
        passed = (value - limit) * sign >= 0
        ok &= passed
        print(
            f"{'PASS' if passed else 'FAIL'} {label}: {value} (bar {round(limit, 2)})"
        )

    # Verify reported.tsv items in sent-chat rank 0
    reported_path = Path(__file__).resolve().parent / "reported.tsv"
    reported_lines = (
        [
            l
            for l in reported_path.read_text(encoding="utf-8").splitlines()
            if l.strip() and not l.lstrip().startswith("#")
        ]
        if reported_path.is_file()
        else []
    )
    if reported_lines:
        sent_chat_path = SETS / "sent-chat.tsv"
        cand_sent_path = Path(path).parent / f"{cand}.sent-chat.tsv"
        if not sent_chat_path.is_file() or not cand_sent_path.is_file():
            print(f"FAIL reported: missing {cand_sent_path.name} or sent-chat.tsv")
            return False
        items = [
            l.split("\t")
            for l in sent_chat_path.read_text(encoding="utf-8").splitlines()
            if l
        ]
        rows = [
            l.split("\t")
            for l in cand_sent_path.read_text(encoding="utf-8").splitlines()
            if l
        ]
        for line in reported_lines:
            fields = line.split("\t")
            context, text = fields[0], fields[1]
            keys = fields[2] if len(fields) > 2 and fields[2] else None
            tracked = len(fields) > 3 and fields[3] == "track"
            row = next(
                (
                    r
                    for i, r in zip(items, rows)
                    if i[0] == context
                    and i[2] == text
                    and (keys is None or i[1] == keys)
                ),
                None,
            )
            if row is None:
                ok = False
                print(f"FAIL reported {text} not in sent-chat")
                continue
            passed = row[0] == "0"
            if tracked:
                print(
                    f"{'PASS' if passed else 'INFO'} tracked {row[1]} -> {text} (rank {row[0]}): {row[3]}"
                )
            else:
                ok &= passed
                print(
                    f"{'PASS' if passed else 'FAIL'} reported {row[1]} -> {text} first: {row[3]}"
                )
    return ok


if __name__ == "__main__":
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    if sys.argv[1] == "--compare":
        sys.exit(compare(*sys.argv[2:4]))
    elif sys.argv[1] == "--table":
        table(*sys.argv[2:4])
    elif sys.argv[1] == "--bar":
        cand_arg = sys.argv[3] if len(sys.argv) > 3 else None
        base_arg = sys.argv[4] if len(sys.argv) > 4 else None
        sys.exit(0 if bar(sys.argv[2], cand_arg, base_arg) else 1)
    else:
        print(json.dumps(summarise(*sys.argv[1:3]), ensure_ascii=False, indent=1))
