"""Scores the Japanese harness's results (#565).

score.py OUT_DIR [SETS_DIR]         summary.json of one run (bench.sh's STACK.SET.tsv and .keys files;
                                    sets in SETS_DIR, default sets/)
score.py --compare RUN1 RUN2        exit 1 unless every item's results are byte-for-byte equal and
                                    latencies (key_ms, convert_ms, next_ms) p50/p95 are within 25 %
score.py --table RUN1 RUN2          Markdown report table: run 1, with run 2's latencies in brackets
score.py --bar [--baseline BASE.json] SUMMARY [CAND BASE]
                                    exit 1 unless candidate stack (default ja-core) meets the quality bar
                                    against baseline (default ref, else mozc-pc/mozc-touch; optionally loaded
                                    from --baseline BASE.json when absent from SUMMARY) and reported.tsv
"""

import difflib
import json
import sys
from pathlib import Path

SETS = Path(__file__).resolve().parent / "sets"
STACKS = {
    "mozc-pc": "Mozc (PC: romaji + Space)",
    "mozc-touch": "Mozc (Touch: mixed + zero-query)",
    "ja-dict": "SebType's 日本語 (ja.dict PC)",
    "ja-dict-touch": "SebType's 日本語 (ja.dict Touch)",
    "ja-pc": "SebType's 日本語 (PC: core + LM)",
    "ja-touch": "SebType's 日本語 (Touch: core + LM)",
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
            all_ranks = [int(r[0]) for r in rows]
            if kind == "ctx-multiturn":
                turn_pairs = []
                ent_pairs = []
                cold_rank: dict[str, int] = {}
                ent_rank: dict[str, int] = {}
                ent_cold_ranks: list[int] = []
                ent_learned_ok = ent_cold_non1_n = 0
                fg_ok = fg_n = 0
                fg_changed_n = fg_reverted_ok = 0
                setup_fail_sessions: set[str] = set()
                for it, r, rk in zip(items, rows, all_ranks):
                    note = it[3] if len(it) > 3 else ""
                    act = "verify"
                    sid = ""
                    send = True
                    for tok in note.split(";"):
                        if tok.startswith("s="):
                            sid = tok[2:]
                        elif tok.startswith("send="):
                            send = tok[5:] != "0"
                        elif tok.startswith("action="):
                            act = tok[7:]
                    if rk == -2:
                        setup_fail_sessions.add(
                            sid or f"row_{len(setup_fail_sessions)}"
                        )
                        continue
                    if act == "turn_commit" and not send:
                        cold_rank[sid] = rk
                    elif act == "verify_turn":
                        turn_pairs.append((it, r, rk))
                    elif act == "verify_entity":
                        ent_pairs.append((it, r, rk))
                        ent_rank[sid] = rk
                        if sid in cold_rank:
                            cr = cold_rank[sid]
                            ent_cold_ranks.append(cr)
                            if cr != 0:
                                ent_cold_non1_n += 1
                                ent_learned_ok += int(rk == 0)
                    elif act == "forget":
                        fg_n += 1
                        if sid in cold_rank:
                            cr = cold_rank[sid]
                            reverted = rk == cr
                            fg_ok += int(reverted)
                            if cr != 0 and ent_rank.get(sid) == 0:
                                fg_changed_n += 1
                                fg_reverted_ok += int(reverted)
                        else:
                            fg_ok += int(rk != 0)
                scored_pairs = turn_pairs + ent_pairs
                skipped = len(setup_fail_sessions)
            else:
                scored_pairs = [
                    (it, r, rk) for it, r, rk in zip(items, rows, all_ranks) if rk != -2
                ]
                skipped = len(rows) - len(scored_pairs)
            ranks = [rk for _, _, rk in scored_pairs]
            n = len(ranks)

            # Character Error Rate (CER %) of top-1 candidate vs target
            edits = 0
            chars = 0
            for it, r, _ in scored_pairs:
                tgt = it[2]
                top1 = r[3].split("|")[0] if len(r) > 3 and r[3] else ""
                edits += levenshtein(tgt, top1)
                chars += len(tgt)

            m = {
                "items": len(rows),
                "top1": pct(sum(r == 0 for r in ranks), n),
                "top3": pct(sum(0 <= r < 3 for r in ranks), n),
                "page1": pct(sum(0 <= r < PAGE_SIZE for r in ranks), n),
                "cer": round(100.0 * edits / chars, 2) if chars else 0.0,
            }
            if kind == "ctx-multiturn":
                tr = [rk for _, _, rk in turn_pairs]
                er = [rk for _, _, rk in ent_pairs]
                m["verify_items"] = n
                m["multiturn_metrics"] = {
                    "setup_failures": len(setup_fail_sessions),
                    "turn_n": len(tr),
                    "turn_top1": pct(sum(x == 0 for x in tr), len(tr)),
                    "turn_top3": pct(sum(0 <= x < 3 for x in tr), len(tr)),
                    "entity_n": len(er),
                    "entity_top1": pct(sum(x == 0 for x in er), len(er)),
                    "entity_top3": pct(sum(0 <= x < 3 for x in er), len(er)),
                    "entity_cold_top1": pct(
                        sum(x == 0 for x in ent_cold_ranks), len(ent_cold_ranks)
                    ),
                    "entity_cold_non1_n": ent_cold_non1_n,
                    "entity_learned_top1": pct(ent_learned_ok, ent_cold_non1_n),
                    "forget_n": fg_n,
                    "forget_clean": pct(fg_ok, fg_n),
                    "forget_changed_on_learn_n": fg_changed_n,
                    "forget_reverted_pct": pct(fg_reverted_ok, fg_changed_n),
                }
            if skipped:
                m["skipped"] = skipped

            if kind == "ctx-long-span":
                ctx_b: dict[str, list[int]] = {}
                for it, _, rk in scored_pairs:
                    note = it[3] if len(it) > 3 else ""
                    bname = "other"
                    for tok in note.split(";"):
                        if tok.startswith("bin="):
                            bname = tok[4:]
                            break
                    ctx_b.setdefault(bname, []).append(rk)
                if ctx_b:
                    m["by_ctx_bin"] = {
                        k: {
                            "n": len(v),
                            "top1": pct(sum(x == 0 for x in v), len(v)),
                            "top3": pct(sum(0 <= x < 3 for x in v), len(v)),
                            "page1": pct(sum(0 <= x < PAGE_SIZE for x in v), len(v)),
                        }
                        for k, v in sorted(ctx_b.items())
                    }

            if kind == "ctx-disambig":
                tag_b: dict[str, list[int]] = {}
                for it, _, rk in scored_pairs:
                    note = it[3] if len(it) > 3 else ""
                    tname = "other"
                    for tok in note.split(";"):
                        if tok.startswith("tag="):
                            tname = tok[4:]
                            break
                    tag_b.setdefault(tname, []).append(rk)
                if tag_b:
                    m["by_tag"] = {
                        k: {
                            "n": len(v),
                            "top1": pct(sum(x == 0 for x in v), len(v)),
                            "top3": pct(sum(0 <= x < 3 for x in v), len(v)),
                            "page1": pct(sum(0 <= x < PAGE_SIZE for x in v), len(v)),
                        }
                        for k, v in sorted(tag_b.items())
                    }

            if kind.startswith(("sent-", "long-")):
                total_m = right_m = short = 0
                for it, r, _ in scored_pairs:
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
                for it, _, rk in scored_pairs:
                    k = it[3].split(":")[0] if len(it) > 3 and it[3] else "other"
                    kinds.setdefault(k, []).append(rk == 0)
                m["top1_by_kind"] = {
                    k: pct(sum(v), len(v)) for k, v in sorted(kinds.items())
                }

            kf = out / f"{f.name}.keys"
            if kf.is_file():
                k_us, c_us, n_us, r_kb = parse_keys_file(kf)
                rss = max(rss, r_kb)
                if kind in ("ctx-disambig", "next-ctx-multiturn"):
                    # Keep per-set latency inside the new set's summary dict without perturbing
                    # archived top-level key_ms/convert_ms/next_ms populations.
                    if k_us:
                        m["key_ms"] = latency_pair(k_us)
                    if c_us:
                        m["convert_ms"] = latency_pair(c_us)
                    if n_us:
                        m["next_ms"] = latency_pair(n_us)
                else:
                    keys.extend(k_us)
                    converts.extend(c_us)
                    nxts.extend(n_us)
            s[name] = m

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
            f"Next word top-1 / top-3 / page-1† (zero-query, {src}, {n})",
            lambda s, nm=name: cell(
                s,
                nm,
                lambda m: (
                    f"{m['top1']} / {m['top3']} / {m['page1']} %"
                    + (f" ({m['skipped']} skipped)" if m.get("skipped") else "")
                ),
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

    ref_cl = any_stack("ctx-long-span")
    if ref_cl:
        n = sa[ref_cl]["ctx-long-span"]["items"]
        row(
            f"Long-context span top-1 / top-3 / page-1 / CER ({n})",
            lambda s: cell(
                s,
                "ctx-long-span",
                lambda m: f"{m['top1']} / {m['top3']} / {m['page1']} % ({m['cer']} %)",
            ),
        )
        for bk in sa[ref_cl]["ctx-long-span"].get("by_ctx_bin", {}):
            nb = sa[ref_cl]["ctx-long-span"]["by_ctx_bin"][bk]["n"]
            row(
                f"… `ctx-long-span` [{bk} chars] top-1 / top-3 ({nb})",
                lambda s, bk=bk: cell(
                    s,
                    "ctx-long-span",
                    lambda m, bkk=bk: (
                        f"{m['by_ctx_bin'][bkk]['top1']} / {m['by_ctx_bin'][bkk]['top3']} %"
                        if bkk in m.get("by_ctx_bin", {})
                        else "—"
                    ),
                ),
            )

    ref_mt = any_stack("ctx-multiturn")
    if ref_mt:
        mm0 = sa[ref_mt]["ctx-multiturn"].get("multiturn_metrics", {})
        row(
            f"Multi-turn sessions: turn / entity (learned vs cold) / forget ({mm0.get('turn_n', 0)}/{mm0.get('entity_n', 0)}/{mm0.get('forget_n', 0)})",
            lambda s: cell(
                s,
                "ctx-multiturn",
                lambda m: (
                    f"{m['multiturn_metrics']['turn_top1']} / "
                    f"{m['multiturn_metrics']['entity_top1']} "
                    f"(+{m['multiturn_metrics'].get('entity_learned_top1', 0.0)} on non-#1 vs cold {m['multiturn_metrics'].get('entity_cold_top1', 0.0)}) / "
                    f"{m['multiturn_metrics']['forget_clean']} %"
                    + (
                        f" [FAIL:{m['multiturn_metrics']['setup_failures']}]"
                        if m["multiturn_metrics"].get("setup_failures", 0)
                        else ""
                    )
                    if "multiturn_metrics" in m
                    else f"{m['top1']} / {m['top3']} %"
                ),
            ),
        )

    ref_cd = any_stack("ctx-disambig")
    if ref_cd:
        n = sa[ref_cd]["ctx-disambig"]["items"]
        row(
            f"Context disambiguation top-1 / top-3 / page-1 / CER ({n})",
            lambda s: cell(
                s,
                "ctx-disambig",
                lambda m: f"{m['top1']} / {m['top3']} / {m['page1']} % ({m['cer']} %)",
            ),
        )
        for tk in sa[ref_cd]["ctx-disambig"].get("by_tag", {}):
            nt = sa[ref_cd]["ctx-disambig"]["by_tag"][tk]["n"]
            row(
                f"… `ctx-disambig` [{tk}] top-1 / top-3 ({nt})",
                lambda s, tk=tk: cell(
                    s,
                    "ctx-disambig",
                    lambda m, tkk=tk: (
                        f"{m['by_tag'][tkk]['top1']} / {m['by_tag'][tkk]['top3']} %"
                        if tkk in m.get("by_tag", {})
                        else "—"
                    ),
                ),
            )

    ref_ncm = any_stack("next-ctx-multiturn")
    if ref_ncm:
        n = sa[ref_ncm]["next-ctx-multiturn"]["items"]
        row(
            f"Multi-turn next word top-1 / top-3 / page-1† (zero-query, {n})",
            lambda s: cell(
                s,
                "next-ctx-multiturn",
                lambda m: (
                    f"{m['top1']} / {m['top3']} / {m['page1']} %"
                    + (f" ({m['skipped']} skipped)" if m.get("skipped") else "")
                ),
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
        "\n*In PC mode, multi-segment top-3 / page-1 alternatives vary only the focused first segment.\n"
        "†Zero-query next-word is informational (excluded from `--bar` accuracy gating): touch Mozc commits "
        "only the single preceding morpheme via romaji + candidate selection (rows whose committed text does "
        "not match the intended morpheme are skipped rather than scored with wrong history)."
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
# Additional long-context & multi-turn sets gated against `ref` (never required in archived mozc.json).
BAR_REF_EXTRA_SETS = ["ctx-long-span", "ctx-multiturn", "ctx-disambig"]


def _gate_sets(
    ours: dict,
    cand: str,
    ref_stack: dict,
    ref_name: str,
    set_names: list[str],
    slack: float,
    checks: list[tuple[str, float, float, int]],
) -> bool:
    """Require every set in SET_NAMES in both OURS and REF_STACK; append top1/top3 checks."""
    ok = True
    for name in set_names:
        if name not in ref_stack:
            print(f"FAIL {name} missing from {ref_name}")
            ok = False
            continue
        if name not in ours:
            print(f"FAIL {name} missing from {cand}")
            ok = False
            continue
        for k in ("top1", "top3"):
            checks.append(
                (
                    f"{name} {k} >= {ref_name} - {slack}",
                    ours[name][k],
                    max(0.0, round(ref_stack[name][k] - slack, 2)),
                    1,
                )
            )
    return ok


def _gate_latency(
    ours: dict,
    cand: str,
    ref_stack: dict,
    ref_name: str,
    metric: str,
    checks: list[tuple[str, float, float, int]],
) -> bool:
    """Require METRIC p95 in both OURS and REF_STACK and check p95 <= ref x BAR_TIME."""
    ours_v = ours.get(metric)
    base_v = ref_stack.get(metric)
    if base_v is None or base_v[1] <= 0:
        print(f"FAIL {metric} missing or zero in {ref_name}")
        return False
    if ours_v is None:
        print(f"FAIL {metric} missing from {cand}")
        return False
    limit = max(
        round(base_v[1] * BAR_TIME, 2),
        round(base_v[1] + LATENCY_FLOOR_MS, 2),
    )
    checks.append((f"{metric} p95 <= {ref_name} x {BAR_TIME}", ours_v[1], limit, -1))
    return True


def bar(
    path: str | Path,
    cand: str | None = None,
    base: str | None = None,
    baseline: str | Path | None = None,
) -> bool:
    """Gate candidate stack against Mozc (0.0-pt slack, #565) and separately against ref (2.0-pt slack).

    Protocol matrix:
      - touch-only (cand has convert_ms is None): requires BAR_PC_SETS + BAR_PREDICT_SETS + key_ms + next_ms
        against mozc-touch (does not require PC convert_ms).
      - pc-only (explicit base='mozc-pc', or mozc-touch absent): requires BAR_PC_SETS + key_ms + convert_ms
        against mozc-pc.
      - combined (cand has convert_ms and mozc-touch is present): requires BAR_PC_SETS + key_ms + convert_ms
        against mozc-pc AND BAR_PREDICT_SETS + next_ms against mozc-touch.
    When 'ref' is also present in summary (and cand != 'ref'), a separate 2.0-pt regression gate runs
    against 'ref' in addition to — never overriding or relaxing — the 0.0-pt Mozc parity gate.
    When `baseline` is given (e.g. `baselines/mozc.json`), any baseline stack absent from `summary`
    is loaded from it so archived Mozc baselines gate runs even after engines/mozc/ is removed.
    Zero-query next-* accuracy is informational in table.md and not gated in --bar.
    """
    summary = json.loads(Path(path).read_text(encoding="utf-8"))
    if baseline is not None:
        base_summary = json.loads(Path(baseline).read_text(encoding="utf-8"))
        for k, v in base_summary.items():
            summary.setdefault(k, v)
    if cand is None:
        cand = "ja-core"

    if cand not in summary:
        print(f"FAIL bar: candidate stack {cand!r} missing from summary")
        return False

    ours = summary[cand]
    if base is not None:
        if base not in summary:
            print(f"FAIL bar: baseline stack {base!r} missing from summary")
            return False
        if cand == base:
            print(
                f"FAIL bar: candidate and baseline stack must be distinct (both {cand!r})"
            )
            return False

    has_pc = "mozc-pc" in summary and cand != "mozc-pc"
    has_touch = "mozc-touch" in summary and cand != "mozc-touch"
    has_ref = "ref" in summary and cand != "ref"

    if base is None and not (has_pc or has_touch or has_ref):
        print("FAIL bar: no baseline stack (mozc-pc, mozc-touch, or ref) in summary")
        return False

    # Determine which protocol(s) the candidate is being evaluated on.
    if base == "mozc-touch":
        protocol = "touch"
    elif base == "mozc-pc":
        protocol = "pc"
    elif ours.get("convert_ms") is None and has_touch:
        protocol = "touch"
    elif has_pc and has_touch:
        protocol = "combined"
    elif has_pc:
        protocol = "pc"
    elif has_touch:
        protocol = "touch"
    else:
        protocol = "touch" if ours.get("convert_ms") is None else "pc"

    ok = True
    checks: list[tuple[str, float, float, int]] = []

    # 1. Mozc parity gate (strict 0.0-pt slack; never superseded by ref).
    if base in (None, "mozc-pc") and protocol in ("pc", "combined"):
        if not has_pc:
            print("FAIL bar: mozc-pc missing from summary")
            return False
        ok &= _gate_sets(
            ours, cand, summary["mozc-pc"], "mozc-pc", BAR_PC_SETS, 0.0, checks
        )
        ok &= _gate_latency(ours, cand, summary["mozc-pc"], "mozc-pc", "key_ms", checks)
        ok &= _gate_latency(
            ours, cand, summary["mozc-pc"], "mozc-pc", "convert_ms", checks
        )

    if base in (None, "mozc-touch") and protocol in ("touch", "combined"):
        if not has_touch:
            print("FAIL bar: mozc-touch missing from summary")
            return False
        touch_sets = (
            BAR_PC_SETS + BAR_PREDICT_SETS if protocol == "touch" else BAR_PREDICT_SETS
        )
        ok &= _gate_sets(
            ours, cand, summary["mozc-touch"], "mozc-touch", touch_sets, 0.0, checks
        )
        if protocol == "touch":
            ok &= _gate_latency(
                ours, cand, summary["mozc-touch"], "mozc-touch", "key_ms", checks
            )
        ok &= _gate_latency(
            ours, cand, summary["mozc-touch"], "mozc-touch", "next_ms", checks
        )

    # 2. Separate ref regression gate (2.0-pt slack; runs in addition to Mozc, never replaces it).
    if has_ref and base in (None, "ref"):
        ref_sets = BAR_PC_SETS if protocol == "pc" else BAR_PC_SETS + BAR_PREDICT_SETS
        # Whenever ref supplies ctx-long-span or ctx-multiturn, require candidate to supply and pass it too.
        extra_ref = [nm for nm in BAR_REF_EXTRA_SETS if nm in summary["ref"]]
        ok &= _gate_sets(
            ours, cand, summary["ref"], "ref", ref_sets + extra_ref, BAR_POINTS, checks
        )
        ok &= _gate_latency(ours, cand, summary["ref"], "ref", "key_ms", checks)
        if protocol in ("pc", "combined"):
            ok &= _gate_latency(ours, cand, summary["ref"], "ref", "convert_ms", checks)
        if protocol in ("touch", "combined"):
            ok &= _gate_latency(ours, cand, summary["ref"], "ref", "next_ms", checks)

    if "ctx-multiturn" in ours and "multiturn_metrics" in ours["ctx-multiturn"]:
        sf = ours["ctx-multiturn"]["multiturn_metrics"].get("setup_failures", 0)
        if sf > 0:
            print(f"FAIL ctx-multiturn setup integrity (0 turn_commit failures): {sf}")
            ok = False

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
        baseline_arg = None
        pos = []
        i = 2
        while i < len(sys.argv):
            if sys.argv[i] == "--baseline":
                if i + 1 >= len(sys.argv):
                    raise SystemExit("score.py --bar: --baseline requires a path")
                baseline_arg = sys.argv[i + 1]
                i += 2
            elif sys.argv[i].startswith("--baseline="):
                baseline_arg = sys.argv[i].split("=", 1)[1]
                i += 1
            else:
                pos.append(sys.argv[i])
                i += 1
        if not pos:
            raise SystemExit("score.py --bar: SUMMARY path required")
        cand_arg = pos[1] if len(pos) > 1 else None
        base_arg = pos[2] if len(pos) > 2 else None
        sys.exit(0 if bar(pos[0], cand_arg, base_arg, baseline=baseline_arg) else 1)
    else:
        print(json.dumps(summarise(*sys.argv[1:3]), ensure_ascii=False, indent=1))
