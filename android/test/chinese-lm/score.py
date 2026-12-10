"""Scores the Chinese harness's results (#259).

score.py OUT_DIR [SETS_DIR]      summary.json of one run (bench.sh's STACK.SET.tsv and .keys files; the sets
                                 in SETS_DIR, default sets/: a dev run's are in its dev folder)
score.py --compare RUN1 RUN2     exit 1 unless every item's results are equal and per-key p50 and p95 within 25 %
score.py --table RUN1 RUN2       the report's table: run 1, with run 2's latency in brackets
score.py --profile OUT_DIR       where a key's time goes, per stack (zhbench's profile=1 .prof files)
score.py --bar SUMMARY [STACK [BASE]]
                                 exit 1 unless STACK (default core, plus pinyin-core when present) passes the
                                 quality bar against BASE (default ref for core, core/ref for pinyin-core; #557, #564)
"""

import difflib
import json
import sys
from pathlib import Path

SETS = Path(__file__).resolve().parent / "sets"
STACKS = {
    "rime": "Legacy: Rime, rime-ice + 白霜 + octagram",
    "pinyin": "SebType's PinyinEngine alone (zh.dict, #564)",
    "model": "PinyinEngine, re-ranked by SebType's Chinese model",
    "gen": "… and the model's own candidates",
    "core": "SebType's 中文: the model around PinyinEngine in core/ (#264, #564)",
    "ref": "… with the reference model (the default branch's)",
    "pinyin-core": "SebType's 中文: the model around PinyinEngine in core/ (#564)",
}


def pct(n, d):
    return round(100 * n / d, 1) if d else 0.0


def words_right(target, words, top1):
    """The target's words that the first candidate has, aligned by difflib."""
    matched = set()
    for b in difflib.SequenceMatcher(
        None, target, top1, autojunk=False
    ).get_matching_blocks():
        matched.update(range(b.a, b.a + b.size))
    right, at = 0, 0
    for w in words:
        right += all(i in matched for i in range(at, at + len(w)))
        at += len(w)
    return right


def percentile(xs, p):
    return (
        round(sorted(xs)[min(len(xs) - 1, int(len(xs) * p))] / 1000, 2) if xs else 0.0
    )


def summarise(out, sets=SETS):
    out, sets = Path(out), Path(sets)
    summary = {}
    for stack in STACKS:
        files = sorted(out.glob(f"{stack}.*.tsv"))
        if not files:
            continue
        s = summary[stack] = {}
        keys, nxt, rss = [], [], 0
        for f in files:
            name = f.stem.split(".", 1)[1]
            kind = name.removeprefix("dev-")
            items = [
                l.split("\t")
                for l in (sets / f"{name}.tsv").read_text(encoding="utf-8").splitlines()
            ]
            rows = [l.split("\t") for l in f.read_text(encoding="utf-8").splitlines()]
            assert len(rows) == len(items), f"{f}: {len(rows)} of {len(items)} items"
            ranks = [int(r[0]) for r in rows]
            n = len(ranks)
            m = {
                "items": n,
                "top1": pct(sum(r == 0 for r in ranks), n),
                "top3": pct(sum(0 <= r < 3 for r in ranks), n),
                "page1": pct(sum(0 <= r < 5 for r in ranks), n),  # rime-ice's page of 5
            }
            if kind.startswith(("sent-", "long-")):
                total = right = short = 0
                for it, r in zip(items, rows):
                    top1 = r[3].split("|")[0] if r[3] else ""
                    short += len(top1) < len(it[2])
                    if "typo" not in name:  # the note: the clause's words
                        words = it[3].split(" ")
                        total += len(words)
                        right += words_right(it[2], words, top1)
                if total:
                    m["words"] = pct(right, total)
                # A first candidate that leaves out part of what was typed (#563).
                m["short"] = pct(short, n)
            if kind in ("typo", "variants"):
                kinds = {}
                for it, r in zip(items, ranks):
                    k = it[3].split("+")[0] if "+" not in it[3] else "two"
                    kinds.setdefault(k, []).append(r == 0)
                m["top1_by_kind"] = {
                    k: pct(sum(v), len(v)) for k, v in sorted(kinds.items())
                }
            s[name] = m
            times = [l for l in (out / f"{f.name}.keys").read_text().splitlines()]
            rss = max(rss, int(times[-1].split()[1]))
            (nxt if kind.startswith("next-") else keys).extend(
                float(t) for t in times[:-1]
            )
        s["key_ms"] = [percentile(keys, 0.5), percentile(keys, 0.95)]
        s["next_ms"] = [percentile(nxt, 0.5), percentile(nxt, 0.95)]
        s["rss_mb"] = round(rss / 1024)
    return summary


def compare(a, b):
    """Every item's rank and first three candidates must match (so every count does), and p50 and p95 per key.
    Each run's folder must hold every set its summary scored, with every item."""
    da, db = Path(a).parent, Path(b).parent
    sa, sb = json.loads(Path(a).read_text()), json.loads(Path(b).read_text())
    for d, s in ((da, sa), (db, sb)):
        for st, m in s.items():
            for name, v in m.items():
                f = d / f"{st}.{name}.tsv"
                if isinstance(v, dict) and (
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
        ra = (da / name).read_text(encoding="utf-8").splitlines()
        rb = (db / name).read_text(encoding="utf-8").splitlines()
        diff += [f"{name} item {i}" for i, (x, y) in enumerate(zip(ra, rb)) if x != y]
        if len(ra) != len(rb):
            diff.append(f"{name}: {len(ra)} vs {len(rb)} items")
    if diff:
        print(f"{len(diff)} items differ between the runs: " + ", ".join(diff[:5]))
        return 1
    for st in sa:
        for p, (x, y) in zip(("p50", "p95"), zip(sa[st]["key_ms"], sb[st]["key_ms"])):
            if abs(x - y) > 0.25 * max(x, y):
                print(f"{st}: per-key {p} {x} vs {y} ms")
                return 1
    print("every item's results equal, per-key p50 and p95 within 25 %")
    return 0


def table(a, b):
    a, b = json.loads(Path(a).read_text()), json.loads(Path(b).read_text())
    stacks = [s for s in STACKS if s in a]
    rows = []

    def row(label, f):
        rows.append(f"| {label} | " + " | ".join(f(s) for s in stacks) + " |")

    for src in ("chat", "news"):
        n = a[stacks[0]][f"sent-{src}"]["items"]
        row(
            f"Sentence right at rank 1, full pinyin ({src}, {n} clauses)",
            lambda s: f"{a[s][f'sent-{src}']['top1']} %",
        )
        row(
            f"Words right in the first candidate ({src})",
            lambda s: f"{a[s][f'sent-{src}']['words']} %",
        )
    for src in ("chat", "news"):
        n = a[stacks[0]][f"long-{src}"]["items"]
        row(
            f"Long clause right at rank 1 / first shorter than typed (13-25 characters, {src}, {n})",
            lambda s: (
                f"{a[s][f'long-{src}']['top1']} / {a[s][f'long-{src}']['short']} %"
            ),
        )
    for src in ("chat", "news"):
        n = a[stacks[0]][f"long-typo-{src}"]["items"]
        row(
            f"… with typos: right at rank 1 / in the top 3 / first shorter than typed ({src}, {n})",
            lambda s: (
                f"{a[s][f'long-typo-{src}']['top1']} / {a[s][f'long-typo-{src}']['top3']}"
                f" / {a[s][f'long-typo-{src}']['short']} %"
            ),
        )
    for src in ("chat", "news"):
        n = a[stacks[0]][f"fuzzy-{src}"]["items"]
        row(
            f"Clause right at rank 1 / in the top 3, every zh, ch, sh typed as z, c, s ({src}, {n})",
            lambda s: (
                f"{a[s][f'fuzzy-{src}']['top1']} / {a[s][f'fuzzy-{src}']['top3']} %"
            ),
        )
    for kind, what in (
        ("abbr", "abbreviated, zd → 知道"),
        ("partial", "last syllable abbreviated, ranh → 然后"),
    ):
        for src in ("chat", "news"):
            n = a[stacks[0]][f"{kind}-{src}"]["items"]
            row(
                f"Word first / in the top 3, {what} ({src}, {n})",
                lambda s: (
                    f"{a[s][f'{kind}-{src}']['top1']} / {a[s][f'{kind}-{src}']['top3']} %"
                ),
            )
    n = a[stacks[0]]["typo"]["items"]
    row(
        f"Typo fixed: intended text first / in the top 3 (phone typos and confusions, {n})",
        lambda s: f"{a[s]['typo']['top1']} / {a[s]['typo']['top3']} %",
    )
    row("… on the first page (5)", lambda s: f"{a[s]['typo']['page1']} %")
    for k in a[stacks[0]]["typo"]["top1_by_kind"]:
        row(f"… first, {k}", lambda s: f"{a[s]['typo']['top1_by_kind'][k]} %")
    # #478: everyday phrases with one dropped, doubled, swapped or neighbouring letter (make-slips.py).
    n = a[stacks[0]]["slips"]["items"]
    row(
        f"Slip fixed: intended phrase first / on the first page (one slip in a common phrase, {n})",
        lambda s: f"{a[s]['slips']['top1']} / {a[s]['slips']['page1']} %",
    )
    n = a[stacks[0]]["variants"]["items"]
    row(
        f"Spellings training lacked before #557 (lue, chsh; fuzzy pairs, off in Rime by default): intended text first / in the top 3 ({n})",
        lambda s: f"{a[s]['variants']['top1']} / {a[s]['variants']['top3']} %",
    )
    for k in a[stacks[0]]["variants"]["top1_by_kind"]:
        row(f"… first, {k}", lambda s: f"{a[s]['variants']['top1_by_kind'][k]} %")
    for name, label in (
        ("exact-protect", "Exact reading protected, fuzzy off (top-1 / top-3)"),
        (
            "exact-multiword",
            "Multi-word everyday compounds protected, fuzzy off (top-1 / top-3)",
        ),
        (
            "fuzzy-exact",
            "Hybrid fuzzy on: frequent fuzzy + everyday exact (top-1 / top-3)",
        ),
        ("three-syl", "3-syllable 1+2 phrases & words (top-1 / top-3)"),
    ):
        if name in a[stacks[0]]:
            n = a[stacks[0]][name]["items"]
            row(
                f"{label} ({n})",
                lambda s, nm=name: f"{a[s][nm]['top1']} / {a[s][nm]['top3']} %",
            )
    for src in ("chat", "news"):
        n = a[stacks[0]][f"next-{src}"]["items"]
        row(
            f"Next word in the top 3, nothing typed ({src}, {n})",
            lambda s: f"{a[s][f'next-{src}']['top3']} %",
        )
    row(
        "Per key, ms p50 / p95 (run 2 in brackets)",
        lambda s: (
            f"{a[s]['key_ms'][0]} / {a[s]['key_ms'][1]} ({b[s]['key_ms'][0]} / {b[s]['key_ms'][1]})"
        ),
    )
    row(
        "Per next-word prediction, ms p50 / p95",
        lambda s: f"{a[s]['next_ms'][0]} / {a[s]['next_ms'][1]}",
    )
    row("Peak RSS of the process", lambda s: f"{a[s]['rss_mb']} MB")
    head = "| Measure (set, items) | " + " | ".join(STACKS[s] for s in stacks) + " |"
    print("\n".join([head, "|---|" + "---|" * len(stacks)] + rows))


# The bar (#557): the keyboard's 中文 against the same code with the reference model, in the same run, so a worse
# model fails. A set's first and top 3 may be at most BAR_POINTS lower (a few items: a retrain moves some either
# way), and the latency's p95 at most BAR_TIME above. The reference's latency is measured beside the model's,
# their jobs taking turns: the machine's load moved the same model's next-word p95 from 13.2 to 16.9 ms between
# runs, which a stored number can't tell from a slower model (#557's r3 "rose" to 20.4 ms; run again just after
# the shipped model, it took 14.3 ms to its 16.9).
BAR_POINTS, BAR_TIME = 2.0, 1.25
BAR_SETS = [
    "sent-chat",
    "sent-news",
    "long-chat",
    "long-news",
    "abbr-chat",
    "abbr-news",
    "partial-chat",
    "partial-news",
    "long-typo-chat",
    "long-typo-news",
    "fuzzy-chat",
    "fuzzy-news",
    "typo",
    "slips",
    "variants",
    "exact-protect",
    "exact-multiword",
    "fuzzy-exact",
    "three-syl",
]


def _bar_one(path, summary, stack, base_stack, prefix=""):
    if stack not in summary or base_stack not in summary:
        print(
            f"FAIL {prefix}missing stack in summary: need {stack!r} and {base_stack!r}"
        )
        return False
    ours, base = summary[stack], summary[base_stack]
    checks = []
    for name in BAR_SETS:
        for k in ("top1", "top3"):
            checks.append(
                (
                    f"{prefix}{name} {k} >= {base_stack} - {BAR_POINTS}",
                    ours[name][k],
                    base[name][k] - BAR_POINTS,
                    1,
                )
            )
    for name in ("next-chat", "next-news"):
        checks.append(
            (
                f"{prefix}{name} top3 >= {base_stack} - {BAR_POINTS}",
                ours[name]["top3"],
                base[name]["top3"] - BAR_POINTS,
                1,
            )
        )
    for k in ("key_ms", "next_ms"):
        checks.append(
            (
                f"{prefix}{k} p95 <= {base_stack} x {BAR_TIME}",
                ours[k][1],
                round(base[k][1] * BAR_TIME, 2),
                -1,
            )
        )
    ok = True
    for name, value, limit, sign in checks:
        passed = (value - limit) * sign >= 0
        ok &= passed
        print(f"{'PASS' if passed else 'FAIL'} {name}: {value} (bar {round(limit, 2)})")
    # The clauses the owner reported (reported.tsv, in sent-chat) come first (#612).
    sets = Path(__file__).parent / "sets"
    items = [
        l.split("\t")
        for l in (sets / "sent-chat.tsv").read_text(encoding="utf-8").splitlines()
    ]
    rows = [
        l.split("\t")
        for l in (Path(path).parent / f"{stack}.sent-chat.tsv")
        .read_text(encoding="utf-8")
        .splitlines()
    ]
    for fields in (
        l.split("\t")
        for l in (Path(__file__).parent / "reported.tsv")
        .read_text(encoding="utf-8")
        .splitlines()
        if l.strip()
    ):
        context, text = fields[0], fields[1]
        keys = fields[2] if len(fields) > 2 and fields[2] else None
        tracked = len(fields) > 3 and fields[3] == "track"
        row = next(
            (
                r
                for i, r in zip(items, rows)
                if i[0] == context and i[2] == text and (keys is None or i[1] == keys)
            ),
            None,
        )
        if row is None:
            ok = False
            label = f"{context + ' | ' if context else ''}{keys + ' → ' if keys else ''}{text}"
            print(f"FAIL {prefix}reported {label} not in sent-chat")
            continue
        passed = row[0] == "0"
        if tracked:
            status = "PASS" if passed else "INFO"
            print(
                f"{status} {prefix}tracked {context + ' | ' if context else ''}{row[1]} → {text} (rank {row[0]}): {row[3]}"
            )
        else:
            ok &= passed
            print(
                f"{'PASS' if passed else 'FAIL'} {prefix}reported {context + ' | ' if context else ''}{row[1]} → {text} first: {row[3]}"
            )

    # Absolute #779/#777/#776 guardrails (independent of ref so regressions cannot hide behind ref).
    def _load_set_rows(set_name):
        it_path = sets / f"{set_name}.tsv"
        r_path = Path(path).parent / f"{stack}.{set_name}.tsv"
        if not it_path.exists() or not r_path.exists():
            return None, None
        return (
            [
                l.split("\t")
                for l in it_path.read_text(encoding="utf-8").splitlines()
                if l.strip()
            ],
            [
                l.split("\t")
                for l in r_path.read_text(encoding="utf-8").splitlines()
                if l.strip()
            ],
        )

    ep_items, ep_rows = _load_set_rows("exact-protect")
    if ep_items is not None:
        hijacks = []
        for it, r in zip(ep_items, ep_rows):
            note = it[3] if len(it) > 3 else ""
            if note.startswith("no_hijack="):
                top3 = r[3].split("|") if len(r) > 3 else []
                for bad in note.split("=", 1)[1].split(","):
                    if bad in top3:
                        hijacks.append(f"{it[1]}→{bad} (got {r[3]})")
        passed = (
            not hijacks
            and ours["exact-protect"]["top3"] >= 90.0
            and ours["exact-protect"]["page1"] >= 95.0
        )
        ok &= passed
        detail = (
            ", ".join(hijacks[:5])
            if hijacks
            else f"top3={ours['exact-protect']['top3']} page1={ours['exact-protect']['page1']}"
        )
        print(
            f"{'PASS' if passed else 'FAIL'} {prefix}exact-protect guard (0 hijacks, top3>=90, page1>=95): {detail}"
        )

    em_items, em_rows = _load_set_rows("exact-multiword")
    if em_items is not None:
        hijacks = []
        for it, r in zip(em_items, em_rows):
            note = it[3] if len(it) > 3 else ""
            if note.startswith("no_hijack="):
                top3 = r[3].split("|") if len(r) > 3 else []
                for bad in note.split("=", 1)[1].split(","):
                    if bad in top3:
                        hijacks.append(f"{it[1]}→{bad} (got {r[3]})")
        em = ours["exact-multiword"]
        passed = (
            not hijacks
            and em["top1"] >= 82.0
            and em["top3"] >= 90.0
            and em["page1"] >= 90.0
        )
        ok &= passed
        detail = (
            ", ".join(hijacks[:5])
            if hijacks
            else f"top1={em['top1']} top3={em['top3']} page1={em['page1']}"
        )
        print(
            f"{'PASS' if passed else 'FAIL'} {prefix}exact-multiword guard (0 hijacks, top1>=82, top3>=90, page1>=90): {detail}"
        )

    fe_items, fe_rows = _load_set_rows("fuzzy-exact")
    if fe_items is not None:
        misses = []
        for it, r in zip(fe_items, fe_rows):
            rank = int(r[0])
            note = it[3] if len(it) > 3 else ""
            if note == "fuzzy_top1" and rank != 0:
                misses.append(f"{it[1]}→{it[2]} want #1 got r={rank} ({r[3]})")
            elif note == "exact_top2" and not (0 <= rank < 2):
                misses.append(f"{it[1]}→{it[2]} want top2 got r={rank} ({r[3]})")
            elif note == "exact_top3" and not (0 <= rank < 3):
                misses.append(f"{it[1]}→{it[2]} want top3 got r={rank} ({r[3]})")
        passed = not misses
        ok &= passed
        detail = (
            ", ".join(misses[:5])
            if misses
            else f"top1={ours['fuzzy-exact']['top1']} top3={ours['fuzzy-exact']['top3']}"
        )
        print(
            f"{'PASS' if passed else 'FAIL'} {prefix}fuzzy-exact hybrid guard: {detail}"
        )

    ts_items, _ = _load_set_rows("three-syl")
    if ts_items is not None:
        ts = ours["three-syl"]
        passed = ts["top1"] >= 85.0 and ts["top3"] >= 90.0 and ts["page1"] >= 95.0
        ok &= passed
        print(
            f"{'PASS' if passed else 'FAIL'} {prefix}three-syl guard (top1>=85, top3>=90, page1>=95): "
            f"top1={ts['top1']} top3={ts['top3']} page1={ts['page1']}"
        )

    return ok


def bar(path, stack=None, base_stack=None):
    summary = json.loads(Path(path).read_text())
    if stack is not None:
        ref = base_stack or (
            "core" if stack == "pinyin-core" and "core" in summary else "ref"
        )
        return _bar_one(path, summary, stack, ref, f"[{stack}] ")
    ok = True
    ran = False
    if "core" in summary and "ref" in summary:
        ran = True
        ok &= _bar_one(path, summary, "core", "ref")
    if "pinyin-core" in summary:
        ref = "core" if "core" in summary else "ref"
        if ref in summary:
            ran = True
            ok &= _bar_one(path, summary, "pinyin-core", ref, "[pinyin-core] ")
    if not ran:
        print("FAIL no comparable stacks in summary")
        return False
    return ok


def profile(out):
    """Mean ms per key of each step, over all keys and over the slowest 5 %, and the decodes per key."""
    for stack in STACKS:
        rows = []
        for f in sorted(Path(out).glob(f"{stack}.*.tsv.prof")):
            lines = f.read_text().splitlines()
            head = lines[0].split("\t")
            rows += [dict(zip(head, map(float, l.split("\t")))) for l in lines[1:]]
        if not rows:
            continue
        steps = head[1:-2]
        for r in rows:
            r["total"] = sum(r[s] for s in steps)
        rows.sort(key=lambda r: r["total"])
        slow = rows[int(len(rows) * 0.95) :]
        print(f"{stack}: {len(rows)} keys, mean ms (slowest 5 %)")
        for s in steps + ["total"]:
            mean = lambda rs: sum(r[s] for r in rs) / len(rs) / 1000
            print(f"  {s:14} {mean(rows):6.2f} ({mean(slow):6.2f})")
        for s in ("decodes", "tokens"):
            mean = lambda rs: sum(r[s] for r in rs) / len(rs)
            print(f"  {s:14} {mean(rows):6.1f} ({mean(slow):6.1f})")


if __name__ == "__main__":
    if sys.argv[1] == "--compare":
        sys.exit(compare(*sys.argv[2:4]))
    if sys.argv[1] == "--table":
        table(*sys.argv[2:4])
    elif sys.argv[1] == "--profile":
        profile(sys.argv[2])
    elif sys.argv[1] == "--bar":
        sys.exit(0 if bar(*sys.argv[2:5]) else 1)
    else:
        print(json.dumps(summarise(*sys.argv[1:3]), ensure_ascii=False, indent=1))
