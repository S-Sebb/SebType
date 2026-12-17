"""Scores the English harness's runs.

  score.py RUN_DIR             a JSON summary of every STACK.SET.tsv in RUN_DIR
  score.py --compare S1 S2     exit 0 if two runs' results (every row but its latency) and quality numbers are equal
  score.py --table S1 S2 [T]   the baseline table in Markdown, run 1's numbers with run 2's latency next to them,
                               and today's from T (today.json) in the first column
  score.py --bar S T           exit 0 if the keyboard's English passes the plan's quality bar (§2) against
                               today's in T (today.json: the FUTO-based app's, measured before it was removed)

Each row of a result is: typed, target, committed word, top 3 of the strip, microseconds per key, and after
how many keys the target was first in the top 3 (0: never).
- Typo sets (phone-typos, text-typos, misspellings, and #556's contractions, apostrophes, homographs and
  capitals, where the intended word may be the typed one): fixed = a space commits the intended word; top1 / top3 = the
  intended word is first / among the first three suggestions. homographs' kept fixed / restored fixed: fixed
  over the rows whose target is the typed word / its contraction. capitalised: how many commits are the
  intended word with a capital it doesn't have ("O'Clock" for "o'clock"); lowercased: without one it has
  ("don't" for "Don't" at a sentence start); lowercased I: those of them that are "I" or its forms; gained
  apostrophes: commits that are the intended word with an apostrophe it doesn't have ("Thoma's" for "Thomas"),
  on clean too, but not text-typos' homographs (HOMOGRAPH_BARE).
- clean: changed = a space commits something other than the correct word that was typed; saved = keystrokes
  saved by tapping the word once it is in the top 3 (its letters so far and the tap, against all its letters
  and the space; the tap adds the space).
- next-chat, next-news, next-texts: top3 = the next word is among the three predictions with nothing typed.
Rates are percentages with one decimal. Latency: per key p50 / p95 and per word (all its keys) p50 / p95,
in milliseconds, over the typed sets; per prediction for the next-word sets.
"""

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))  # run with python3 -I, which drops it
from make_sets import HOMOGRAPHS


def pct(n, d):
    return round(100 * n / d, 1) if d else None


def quantile(v, q):
    v = sorted(v)
    return round(v[min(len(v) - 1, int(q * len(v)))] / 1000, 2) if v else None


I_FORMS = {"I", "I'm", "I'll", "I'd", "I've"}
# text-typos' targets keep a homograph's bare form whatever the message meant: its 4 "its" are all "it's" ("Aw
# its"), so an apostrophe there isn't counted as gained.
HOMOGRAPH_BARE = {typed for _, typed, _ in HOMOGRAPHS}
QUALITY = ("changed", "fixed", "top1", "top3", "items")
STACKS = (
    ("today", "Today (2026-11-17, frozen): legacy keyboard"),
    ("sebtype", "SebType decoder + SebType's model"),
    ("core", "SebType: core/'s native English + rebuilt dictionary"),
)


def compare(s1, s2):
    """Every row's results (all but its microseconds) and every quality number must match. Latency differs
    between runs and is left to the table and the perf checks."""
    da, db = Path(s1).parent, Path(s2).parent
    a, b = json.loads(Path(s1).read_text()), json.loads(Path(s2).read_text())
    problems = []
    names = sorted({f.name for d in (da, db) for f in d.glob("*.*.tsv")})
    for name in names:
        ra, rb = [
            [r.split("\t") for r in (d / name).read_text().splitlines()]
            if (d / name).exists()
            else []
            for d in (da, db)
        ]
        # Exclude unused shownAfter (col 5) on ctx-multiturn to avoid async timing flakiness;
        # keep full col-5 diffing on clean (used for keystrokes saved) and all other sets.
        set_name = name.split(".", 1)[1].removesuffix(".tsv")
        ignore_shown_after = set_name == "ctx-multiturn"
        diff = [
            (i, x, y)
            for i, (x, y) in enumerate(zip(ra, rb), 1)
            if (
                x[:4] + x[6:] != y[:4] + y[6:]
                if ignore_shown_after
                else x[:4] + x[5:] != y[:4] + y[5:]
            )
        ]
        if diff:
            i, x, y = diff[0]
            problems.append(
                f"{name}: {len(diff)} rows differ, first row {i} (typed {x[0]!r}): "
                f"committed, top 3, shown after {x[2]} | {x[3]} | {x[5]} vs {y[2]} | {y[3]} | {y[5]}"
            )
        if len(ra) != len(rb):
            problems.append(f"{name}: {len(ra)} vs {len(rb)} rows")
    for stack in sorted(set(a) | set(b)):
        for set_name in sorted(set(a.get(stack, {})) | set(b.get(stack, {}))):
            x, y = (
                a.get(stack, {}).get(set_name, {}),
                b.get(stack, {}).get(set_name, {}),
            )
            for k in QUALITY + ("saved",):
                if x.get(k) != y.get(k):
                    problems.append(f"{stack} {set_name} {k}: {x.get(k)} vs {y.get(k)}")
    if not names:
        problems.append("the runs have no results")
    print("\n".join(problems) or "every row's results and every quality number equal")
    return not problems


def table(s1, s2, today=None):
    a, b = json.loads(Path(s1).read_text()), json.loads(Path(s2).read_text())
    if today:
        a.update(json.loads(Path(today).read_text()))
        b.update(json.loads(Path(today).read_text()))
    cols = [k for k, _ in STACKS if k in a]

    def row(label, set_name, fmt):
        cells = []
        for k in cols:
            x, y = a[k].get(set_name), b[k].get(set_name)
            cells.append(fmt(x, y) if x else "–")
        print(f"| {label} | " + " | ".join(cells) + " |")

    n = lambda s: f"{next(a[k][s] for k in cols if s in a[k])['items']:,}"
    print(
        "| Measure (set, items) | " + " | ".join(dict(STACKS)[k] for k in cols) + " |"
    )
    print("|---|" + "---|" * len(cols))
    for s, name in (
        ("phone-typos", "phone typos"),
        ("text-typos", "phone typos in text messages"),
        ("misspellings", "Wikipedia misspellings"),
    ):
        row(
            f"Typo fixed: a space commits the intended word ({name}, {n(s)})",
            s,
            lambda x, y: f"{x['fixed']} %",
        )
        row(
            f"Intended word first / in the top 3 ({name})",
            s,
            lambda x, y: f"{x['top1']} / {x['top3']} %",
        )
    for s, name in (
        ("contractions", "contractions typed without the apostrophe"),
        ("apostrophes", "contractions in sentences, typed without it"),
        ("homographs", "bare forms that are words too; kept / restored in brackets"),
        ("capitals", "capitalised words"),
    ):
        row(
            f"Right word committed ({name}, {n(s)})",
            s,
            lambda x, y: (
                f"{x['fixed']} %"
                + (
                    f" ({x['kept fixed']} / {x['restored fixed']})"
                    if "kept fixed" in x
                    else ""
                )
            ),
        )
    row(
        f"Correct word wrongly changed (clean words, {n('clean')})",
        "clean",
        lambda x, y: f"{x['changed']} %",
    )
    for s, name in (
        ("next-chat", "chat sentences"),
        ("next-news", "news sentences"),
        ("next-texts", "text messages"),
    ):
        row(
            f"Next word in the top 3, nothing typed ({name}, {n(s)} words)",
            s,
            lambda x, y: f"{x['top3']} %",
        )
    row(
        "Keystrokes saved by tapping the word once in the top 3 (clean words)",
        "clean",
        lambda x, y: f"{x['saved']} %",
    )
    if any("ctx-long" in a[k] for k in cols):
        row(
            f"Long-context right word committed (`ctx-long`, {n('ctx-long')})",
            "ctx-long",
            lambda x, y: f"{x['fixed']} % (top1 {x['top1']} / top3 {x['top3']} %)",
        )
        ref_cl = next(a[k]["ctx-long"] for k in cols if "ctx-long" in a[k])
        for bk in ref_cl.get("by_ctx_bin", {}):
            nb = ref_cl["by_ctx_bin"][bk]["n"]
            row(
                f"… `ctx-long` [{bk} BPE toks] committed ({nb})",
                "ctx-long",
                lambda x, y, bk=bk: (
                    f"{x['by_ctx_bin'][bk]['fixed']} %"
                    if bk in x.get("by_ctx_bin", {})
                    else "–"
                ),
            )
        for kk in ref_cl.get("by_kind", {}):
            nk = ref_cl["by_kind"][kk]["n"]
            row(
                f"… `ctx-long` [{kk}] committed ({nk})",
                "ctx-long",
                lambda x, y, kk=kk: (
                    f"{x['by_kind'][kk]['fixed']} %"
                    if kk in x.get("by_kind", {})
                    else "–"
                ),
            )
    if any("ctx-multiturn" in a[k] for k in cols):
        ref_mt = next(a[k]["ctx-multiturn"] for k in cols if "ctx-multiturn" in a[k])
        mm0 = ref_mt.get("multiturn_metrics", {})
        row(
            f"Multi-turn sessions: turn fixed / entity shield (learned vs cold) / forget unshielded (`ctx-multiturn`, {mm0.get('turn_n', 0)}/{mm0.get('entity_n', 0)}/{mm0.get('forget_n', 0)})",
            "ctx-multiturn",
            lambda x, y: (
                f"{x['multiturn_metrics']['turn_fixed']} / "
                f"{x['multiturn_metrics']['entity_shield']} "
                f"(+{x['multiturn_metrics'].get('entity_learned_shield', 0.0)} on hijacked vs cold {x['multiturn_metrics'].get('entity_cold_kept', 0.0)}) / "
                f"{x['multiturn_metrics']['forget_unshielded']} % "
                f"(clean {x['multiturn_metrics'].get('forget_clean', 0.0)} %)"
                + (
                    f" [FAIL:{x['multiturn_metrics']['setup_failures']}]"
                    if x["multiturn_metrics"].get("setup_failures", 0)
                    else ""
                )
                if "multiturn_metrics" in x
                else f"{x['fixed']} %"
            ),
        )
    if any("ctx-disambig" in a[k] for k in cols):
        row(
            f"Context disambiguation right word committed (`ctx-disambig`, {n('ctx-disambig')})",
            "ctx-disambig",
            lambda x, y: f"{x['fixed']} % (top1 {x['top1']} / top3 {x['top3']} %)",
        )
        ref_cd = next(a[k]["ctx-disambig"] for k in cols if "ctx-disambig" in a[k])
        for kk in ref_cd.get("by_kind", {}):
            nk = ref_cd["by_kind"][kk]["n"]
            row(
                f"… `ctx-disambig` [{kk}] committed ({nk})",
                "ctx-disambig",
                lambda x, y, kk=kk: (
                    f"{x['by_kind'][kk]['fixed']} % (top1 {x['by_kind'][kk]['top1']} / top3 {x['by_kind'][kk]['top3']} %)"
                    if kk in x.get("by_kind", {})
                    else "–"
                ),
            )
    if any("next-ctx-multiturn" in a[k] for k in cols):
        row(
            f"Multi-turn next word in top 3, nothing typed (`next-ctx-multiturn`, {n('next-ctx-multiturn')})",
            "next-ctx-multiturn",
            lambda x, y: f"{x['top3']} %",
        )
    lat = lambda p50, p95: lambda x, y: f"{x[p50]} / {x[p95]} ({y[p50]} / {y[p95]})"
    for s, name in (("clean", "clean words"), ("phone-typos", "phone typos")):
        row(
            f"Per key, ms p50 / p95 ({name}; run 2 in brackets)",
            s,
            lat("key_ms_p50", "key_ms_p95"),
        )
        row(
            f"Per word, all its keys, ms p50 / p95 ({name})",
            s,
            lat("word_ms_p50", "word_ms_p95"),
        )
    row(
        "Per next-word prediction, ms p50 / p95 (chat)",
        "next-chat",
        lat("ms_p50", "ms_p95"),
    )


def bar(path, today_path):
    """The quality bar: SebType's English against today.json's frozen baselines and #556 floors, one line per gated row."""
    ref = json.loads(Path(today_path).read_text())
    today, floor = ref["today"], ref["floor"]
    ours = json.loads(Path(path).read_text())["core"]
    checks = []
    for set_name in ("phone-typos", "misspellings", "text-typos"):
        for k in ("fixed", "top1", "top3"):
            checks.append(
                (
                    f"{set_name} {k} >= today - 2",
                    ours[set_name][k],
                    today[set_name][k] - 2,
                    1,
                )
            )
    checks.append(
        (
            "clean changed <= today",
            ours["clean"]["changed"],
            today["clean"]["changed"],
            -1,
        )
    )
    for set_name in ("next-chat", "next-news", "next-texts"):
        checks.append(
            (
                f"{set_name} top3 >= 90 % of today",
                ours[set_name]["top3"],
                round(0.9 * today[set_name]["top3"], 1),
                1,
            )
        )
    # #556's sets: frozen reference floors in today.json.
    for set_name, k in (
        ("contractions", "fixed"),
        ("apostrophes", "fixed"),
        ("homographs", "kept fixed"),
        ("homographs", "restored fixed"),
        ("capitals", "fixed"),
    ):
        checks.append(
            (f"{set_name} {k} >= floor", ours[set_name][k], floor[set_name][k], 1)
        )
    # A contraction committed in a title's case, "O'Clock" for "o'clock" (#556).
    capitalised = lambda s: sum(
        s[n]["capitalised"] for n in ("contractions", "apostrophes", "homographs")
    )
    checks.append(
        (
            "contractions, apostrophes, homographs capitalised wrongly <= floor",
            capitalised(ours),
            capitalised(floor),
            -1,
        )
    )
    # And one that lost its capital (#556).
    checks.append(
        (
            "contractions, apostrophes, homographs lowercased wrongly",
            sum(
                ours[n]["lowercased"]
                for n in ("contractions", "apostrophes", "homographs")
            ),
            0,
            -1,
        )
    )
    # Capitals: "i" for "I" mid-sentence is most of today's 50 (#568 fixes it; capitals fixed counts it); the
    # rest, names and sentence starts, are 0 to 3 in the pilots.
    checks.append(
        (
            "capitals lowercased wrongly, I's forms aside",
            ours["capitals"]["lowercased"] - ours["capitals"]["lowercased I"],
            5,
            -1,
        )
    )
    # And one with an apostrophe its word lacks, "Thoma's" for "Thomas" (#556): main's r2 commits 1 (phone-typos'
    # "we're" for "were"), one more is allowed for chance. homographs' "won't" for "wont" is its kept fixed row's.
    checks.append(
        (
            "gained apostrophes, homographs aside",
            sum(
                v["gained apostrophes"]
                for n, v in ours.items()
                if n not in ("homographs", "ctx-long", "ctx-multiturn")
                and "gained apostrophes" in v
            ),
            2,
            -1,
        )
    )
    for set_name in ("clean", "phone-typos"):
        checks.append(
            (
                f"{set_name} per-key p95 <= today",
                ours[set_name]["key_ms_p95"],
                today[set_name]["key_ms_p95"],
                -1,
            )
        )
    if "ctx-multiturn" in ours and "multiturn_metrics" in ours["ctx-multiturn"]:
        checks.append(
            (
                "ctx-multiturn setup integrity (0 turn_commit failures)",
                ours["ctx-multiturn"]["multiturn_metrics"].get("setup_failures", 0),
                0,
                -1,
            )
        )
    ok = True
    for name, value, limit, sign in checks:
        passed = (value - limit) * sign >= 0
        ok &= passed
        print(f"{'PASS' if passed else 'FAIL'} {name}: {value} (bar {limit})")
    return ok


def wrong_case(row, wrong):
    """Whether ROW committed its target in another case, with a letter WRONG(committed, target)."""
    return (
        row[2] != row[1]
        and row[2].lower() == row[1].lower()
        and any(wrong(c, t) for c, t in zip(row[2], row[1]))
    )


def _load_notes(set_name):
    p = Path(__file__).parent / "sets" / f"{set_name}.tsv"
    if not p.is_file():
        return []
    notes = []
    for line in p.read_text(encoding="utf-8").splitlines():
        if not line:
            continue
        f = line.split("\t")
        notes.append(f[5] if len(f) > 5 else "")
    return notes


def _parse_note(note):
    out = {}
    for tok in note.split(";"):
        if "=" in tok:
            k, v = tok.split("=", 1)
            out[k] = v
    return out


def main(run_dir):
    summary = {}
    for f in sorted(Path(run_dir).glob("*.tsv")):
        stack, set_name = f.name.split(".")[:2]
        rows = [line.split("\t") for line in f.read_text().splitlines() if line]
        keys = [int(t) for r in rows for t in r[4].split(",") if t]
        words = [sum(int(t) for t in r[4].split(",") if t) for r in rows]
        top3 = [r[3].split(",") if r[3] else [] for r in rows]
        s = {"items": len(rows)}
        if set_name.startswith("next-"):
            s["top3"] = pct(
                sum(r[1].lower() in [w.lower() for w in t] for r, t in zip(rows, top3)),
                len(rows),
            )
            s["ms_p50"], s["ms_p95"] = quantile(keys, 0.5), quantile(keys, 0.95)
        elif set_name == "ctx-multiturn":
            notes = _load_notes(set_name)
            turn_rows, ent_rows, fg_rows = [], [], []
            cold_committed = {}
            ent_committed = {}
            setup_fail_sessions = set()
            verify_keys, verify_words = [], []
            for idx, (r, t) in enumerate(zip(rows, top3)):
                nd = _parse_note(notes[idx] if idx < len(notes) else "")
                act = nd.get("action", "")
                sid = nd.get("s", "")
                if act == "turn_commit":
                    expected = r[1] if r[1] else r[0]
                    if r[2] != expected:
                        setup_fail_sessions.add(sid or f"row_{idx}")
                    # Exclude whole-sentence turn_commit timings from per-key / per-word latency.
                    continue
                if r[2] == "__SETUP_FAIL__":
                    setup_fail_sessions.add(sid or f"row_{idx}")
                    continue
                row_ks = [int(x) for x in r[4].split(",") if x]
                verify_keys.extend(row_ks)
                verify_words.append(sum(row_ks))
                if act == "probe_cold":
                    cold_committed[sid] = r[2]
                elif act == "verify_turn":
                    turn_rows.append((sid, r, t))
                elif act == "verify_entity":
                    ent_rows.append((sid, r, t))
                    ent_committed[sid] = r[2]
                elif act == "forget":
                    fg_rows.append((sid, r, t))
            vrows = turn_rows + ent_rows
            vn = len(vrows)
            ent_cold_kept = ent_cold_n = ent_hijacked_n = ent_learned_ok = 0
            for sid, r, _ in ent_rows:
                if sid in cold_committed:
                    ent_cold_n += 1
                    if cold_committed[sid] == r[1]:
                        ent_cold_kept += 1
                    else:
                        ent_hijacked_n += 1
                        if r[2] == r[1]:
                            ent_learned_ok += 1
            fg_clean = fg_changed_n = fg_reverted_ok = 0
            for sid, r, _ in fg_rows:
                if sid in cold_committed:
                    reverted = r[2] == cold_committed[sid]
                    fg_clean += int(reverted)
                    if cold_committed[sid] != r[1] and ent_committed.get(sid) == r[1]:
                        fg_changed_n += 1
                        fg_reverted_ok += int(reverted)
                else:
                    fg_clean += int(r[2] != r[1])
            s["verify_items"] = vn
            s["fixed"] = pct(sum(r[2] == r[1] for _, r, _ in vrows), vn)
            s["top1"] = pct(sum(t[:1] == [r[1]] for _, r, t in vrows), vn)
            s["top3"] = pct(sum(r[1] in t for _, r, t in vrows), vn)
            s["multiturn_metrics"] = {
                "setup_failures": len(setup_fail_sessions),
                "turn_n": len(turn_rows),
                "turn_fixed": pct(
                    sum(r[2] == r[1] for _, r, _ in turn_rows), len(turn_rows)
                ),
                "turn_top1": pct(
                    sum(t[:1] == [r[1]] for _, r, t in turn_rows), len(turn_rows)
                ),
                "turn_top3": pct(
                    sum(r[1] in t for _, r, t in turn_rows), len(turn_rows)
                ),
                "entity_n": len(ent_rows),
                "entity_shield": pct(
                    sum(r[2] == r[1] for _, r, _ in ent_rows), len(ent_rows)
                ),
                "entity_cold_kept": pct(ent_cold_kept, ent_cold_n),
                "entity_cold_hijacked_n": ent_hijacked_n,
                "entity_learned_shield": pct(ent_learned_ok, ent_hijacked_n),
                "forget_n": len(fg_rows),
                "forget_unshielded": pct(
                    sum(r[2] != r[1] for _, r, _ in fg_rows), len(fg_rows)
                ),
                "forget_clean": pct(fg_clean, len(fg_rows)),
                "forget_changed_on_learn_n": fg_changed_n,
                "forget_reverted_pct": pct(fg_reverted_ok, fg_changed_n),
            }
            s["key_ms_p50"], s["key_ms_p95"] = (
                quantile(verify_keys, 0.5),
                quantile(verify_keys, 0.95),
            )
            s["word_ms_p50"], s["word_ms_p95"] = (
                quantile(verify_words, 0.5),
                quantile(verify_words, 0.95),
            )
        else:
            bare_ok = HOMOGRAPH_BARE if set_name == "text-typos" else set()
            s["gained apostrophes"] = sum(
                "'" in r[2]
                and "'" not in r[1]
                and r[2].replace("'", "").lower() == r[1].lower()
                and r[1].lower() not in bare_ok
                for r in rows
            )
            if set_name == "clean":
                s["changed"] = pct(sum(r[2] != r[1] for r in rows), len(rows))
                full = sum(len(r[1]) + 1 for r in rows)
                spent = sum(int(r[5]) + 1 if int(r[5]) else len(r[1]) + 1 for r in rows)
                s["saved"] = pct(full - spent, full)
            else:
                s["fixed"] = pct(sum(r[2] == r[1] for r in rows), len(rows))
                for k, wrong in (
                    ("capitalised", lambda c, t: c.isupper() and t.islower()),
                    ("lowercased", lambda c, t: c.islower() and t.isupper()),
                ):
                    s[k] = sum(wrong_case(r, wrong) for r in rows)
                    if k == "lowercased":
                        # A part of lowercased: "I'M" for "I'm" gained a capital, it lost none.
                        s["lowercased I"] = sum(
                            wrong_case(r, wrong) for r in rows if r[1] in I_FORMS
                        )
                if set_name == "homographs":
                    # Keeping every typed word fixes most rows: the rows that keep it and those that restore
                    # the apostrophe are barred apart.
                    for k, same in (("kept", True), ("restored", False)):
                        part = [r for r in rows if (r[0] == r[1]) == same]
                        s[f"{k} fixed"] = pct(
                            sum(r[2] == r[1] for r in part), len(part)
                        )
                s["top1"] = pct(
                    sum(t[:1] == [r[1]] for r, t in zip(rows, top3)), len(rows)
                )
                s["top3"] = pct(sum(r[1] in t for r, t in zip(rows, top3)), len(rows))
                if set_name in ("ctx-long", "ctx-disambig"):
                    notes = _load_notes(set_name)
                    bins, kinds = {}, {}
                    for idx, (r, t) in enumerate(zip(rows, top3)):
                        nd = _parse_note(notes[idx] if idx < len(notes) else "")
                        if "bin" in nd:
                            bins.setdefault(nd["bin"], []).append((r, t))
                        elif set_name == "ctx-long":
                            bins.setdefault("other", []).append((r, t))
                        kinds.setdefault(nd.get("kind", "other"), []).append((r, t))
                    if bins:
                        s["by_ctx_bin"] = {
                            bk: {
                                "n": len(v),
                                "fixed": pct(sum(r[2] == r[1] for r, _ in v), len(v)),
                                "top1": pct(sum(t[:1] == [r[1]] for r, t in v), len(v)),
                                "top3": pct(sum(r[1] in t for r, t in v), len(v)),
                            }
                            for bk, v in sorted(bins.items())
                        }
                    if kinds:
                        s["by_kind"] = {
                            kk: {
                                "n": len(v),
                                "fixed": pct(sum(r[2] == r[1] for r, _ in v), len(v)),
                                "top1": pct(sum(t[:1] == [r[1]] for r, t in v), len(v)),
                                "top3": pct(sum(r[1] in t for r, t in v), len(v)),
                            }
                            for kk, v in sorted(kinds.items())
                        }
            s["key_ms_p50"], s["key_ms_p95"] = quantile(keys, 0.5), quantile(keys, 0.95)
            s["word_ms_p50"], s["word_ms_p95"] = (
                quantile(words, 0.5),
                quantile(words, 0.95),
            )
        summary.setdefault(stack, {})[set_name] = s
    json.dump(summary, sys.stdout, indent=1, sort_keys=True)
    print()


if __name__ == "__main__":
    if sys.argv[1] == "--compare":
        sys.exit(0 if compare(*sys.argv[2:4]) else 1)
    elif sys.argv[1] == "--bar":
        sys.exit(0 if bar(*sys.argv[2:4]) else 1)
    elif sys.argv[1] == "--table":
        table(*sys.argv[2:5])
    else:
        main(sys.argv[1])
