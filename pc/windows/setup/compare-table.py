#!/usr/bin/env python3
"""SebType next to its reference input methods on Windows (#659, #674: Weixin IME for 中文): the side-by-side table of test.ps1's
-Only compare runs (compare-<ime>-r<n>.txt, key=value lines) whose typing step passed (driver-results.txt),
and one PASS or FAIL line per row.

    compare-table.py <logs folder> <table.md>

Every row is lower-is-better and is taken over the runs: each side's value is the median of its runs, and
the row's noise is the larger of the two sides' run-to-run spreads (slowest run minus fastest). SebType is
worse when its median is above the reference's by more than the noise, better when below by more, else the
same (Decisions #2, 2026-11-29: SebType ships when no row is worse). Exit 0 when no row is worse.
"""

import statistics
import sys
from pathlib import Path

PAIRS = {
    "中文": ("sebtype-zh", "weixin", "Weixin IME"),
    "日本語": ("sebtype-ja", "msime", "Microsoft Japanese IME"),
}
KEY_ROWS = [  # (row id, label, key in the run's file, unit)
    ("key-p50", "per key p50, all passes", "key_p50_ms", "ms"),
    ("key-p95", "per key p95, all passes", "key_p95_ms", "ms"),
    (
        "missed",
        "keys missed (no change before the next key), all passes",
        "missed_pct",
        "%",
    ),
    ("cold-p50", "per key p50, cold first pass", "cold_key_p50_ms", "ms"),
    ("cold-p95", "per key p95, cold first pass", "cold_key_p95_ms", "ms"),
    ("cold-missed", "keys missed, cold first pass", "cold_missed_pct", "%"),
    ("first-key", "first key in a fresh app", "first_key_ms", "ms"),
]
JA_ROWS = [
    ("convert-p50", "conversion (Space) p50", "convert_p50_ms", "ms"),
    ("convert-p95", "conversion (Space) p95", "convert_p95_ms", "ms"),
    ("convert-missed", "conversions missed", "convert_missed_pct", "%"),
]
# The missed share: the keys that changed no text before the next key are left out of the percentiles,
# so a slow tail shows here instead (#659).
MISSED = {
    "missed_pct": ("keys", "keys_changed_text"),
    "cold_missed_pct": ("cold_keys", "cold_keys_changed_text"),
    "convert_missed_pct": ("converts", "converts_changed_text"),
}


def runs(logs, ime, base):
    """{run number: {key: value}} of an input method's runs whose typing step passed; base: the app's
    private kB before any input method, from base()."""
    # A run that failed timed something else, or only part of it (an input method that typed English
    # letters, Weixin IME at times in a fresh app; a word the hook missed, #674): the driver's outcome decides.
    results = (
        (Path(logs) / "driver-results.txt").read_text(encoding="utf-8-sig").splitlines()
    )
    out = {}
    for f in sorted(Path(logs).glob(f"compare-{ime}-r*.txt")):
        if not any(line.startswith(f"PASS {f.stem}:") for line in results):
            continue
        values = {}
        for line in f.read_text(encoding="utf-8-sig").splitlines():
            k, sep, v = line.partition("=")
            if sep:
                values.setdefault(k, v)
        for key, (sent, changed) in MISSED.items():
            if values.get(sent, "0") not in ("", "0") and values.get(changed):
                values[key] = str(100 * (1 - int(values[changed]) / int(values[sent])))
        if values.get("typed_host_private_kb"):
            values["in_app_private_kb"] = str(
                int(values["typed_host_private_kb"]) - base
            )
        out[int(f.stem.rsplit("-r", 1)[1])] = values
    return out


def base(logs):
    """The app's private kB before it turns to any input method: the median over every run."""
    # The same program at the same step for every input method, yet a run's own reading jumps by about 3 MB
    # (68.5 or 71.5 MB on TCSBackEnd) while its memory after typing doesn't: a run's own base would put
    # that jump in the row (#674).
    return statistics.median_low(
        int(v)
        for f in Path(logs).glob("compare-*-r*.txt")
        for line in f.read_text(encoding="utf-8-sig").splitlines()
        for k, _, v in [line.partition("=")]
        if k == "base_host_private_kb" and v
    )


def number(run, key):
    try:
        v = float(run[key])
    except (KeyError, ValueError):
        return None
    return None if v < 0 else v  # -1: the field didn't change before the next key


def values(rs, key):
    return [v for r in rs.values() if (v := number(r, key)) is not None]


def verdict(ours, theirs):
    """(our median, their median, noise, 'better'|'same'|'worse'), or None with fewer than 2 runs a side."""
    if len(ours) < 2 or len(theirs) < 2:
        return None
    a, b = statistics.median(ours), statistics.median(theirs)
    noise = max(max(ours) - min(ours), max(theirs) - min(theirs))
    return (
        a,
        b,
        noise,
        "worse" if a - b > noise else "better" if b - a > noise else "same",
    )


def cell(values, unit, fmt):
    """The median, the range and the number of runs it is over."""
    m = statistics.median(values)
    return f"{m:{fmt}} {unit} ({min(values):{fmt}}–{max(values):{fmt}}, {len(values)} runs)"


def main(logs, table):
    rows = []  # (row id, label, ours, theirs, unit, fmt, reference)
    b = base(logs)

    for lang, (ours_ime, theirs_ime, ref) in PAIRS.items():
        ours, theirs = runs(logs, ours_ime, b), runs(logs, theirs_ime, b)
        for rid, label, key, unit in KEY_ROWS + (JA_ROWS if lang == "日本語" else []):
            rows.append(
                (
                    f"{ours_ime[8:]}-{rid}",
                    f"{lang} {label}",
                    values(ours, key),
                    values(theirs, key),
                    unit,
                    ".1f",
                    ref,
                )
            )
        # Not values(): an app that gave back memory has a negative growth, a value like any other.
        mb = [
            [
                int(r["in_app_private_kb"]) / 1024
                for r in rs.values()
                if "in_app_private_kb" in r
            ]
            for rs in (ours, theirs)
        ]
        rows.append(
            (
                f"{ours_ime[8:]}-in-app-memory",
                f"{lang} in the app (private, after typing − the run's median starting memory)",
                *mb,
                "MB",
                ".1f",
                ref,
            )
        )

    # All three languages in use: both languages' in-app parts and the input methods' own processes, per round.
    # SebType's 中文 and 日本語 share one sebtype-server, measured after each round's 日本語 run.
    zh, ja, wx, ms = (
        runs(logs, i, b) for i in ("sebtype-zh", "sebtype-ja", "weixin", "msime")
    )
    kb = lambda r, k: int(r.get(k) or 0)
    total, own = ([], []), ([], [])
    for n in sorted(set(zh) & set(ja) & set(wx) & set(ms)):
        # A round counts only with SebType's server and Weixin IME's processes found: none would read as 0 MB.
        if all("in_app_private_kb" in r[n] for r in (zh, ja, wx, ms)) and all(
            r[n].get("own_procs") for r in (zh, ja, wx)
        ):
            ours_own = max(kb(zh[n], "own_private_kb"), kb(ja[n], "own_private_kb"))
            theirs_own = kb(wx[n], "own_private_kb") + kb(ms[n], "own_private_kb")
            own[0].append(ours_own / 1024)
            own[1].append(theirs_own / 1024)
            total[0].append(
                (
                    ours_own
                    + kb(zh[n], "in_app_private_kb")
                    + kb(ja[n], "in_app_private_kb")
                )
                / 1024
            )
            total[1].append(
                (
                    theirs_own
                    + kb(wx[n], "in_app_private_kb")
                    + kb(ms[n], "in_app_private_kb")
                )
                / 1024
            )
    names = lambda rs: (
        ", ".join(sorted({r.get("own_procs") or "none" for r in rs.values()})) or "none"
    )
    ref = f"the references' ({names(wx)}; {names(ms)})"
    rows.append(
        (
            "own-process-memory",
            f"own processes (private): SebType's {names(zh)}",
            own[0],
            own[1],
            "MB",
            ".1f",
            ref,
        )
    )
    rows.append(
        (
            "all-languages-memory",
            "both languages in use: own processes and both in-app parts",
            total[0],
            total[1],
            "MB",
            ".1f",
            ref,
        )
    )

    worse = False
    lines = [
        "| Row | SebType | Reference | Noise | SebType is |",
        "|---|---|---|---|---|",
    ]
    for rid, label, ours, theirs, unit, fmt, ref in rows:
        v = verdict(ours, theirs)
        if v is None:
            print(
                f"FAIL compare-{rid}: {len(ours)} SebType and {len(theirs)} {ref} runs with a value, 2 or more each needed"
            )
            lines.append(
                f"| {label} | {len(ours)} runs | {len(theirs)} runs | – | not measured |"
            )
            worse = True
            continue
        a, b, noise, word = v
        worse |= word == "worse"
        print(
            f"{'FAIL' if word == 'worse' else 'PASS'} compare-{rid}: SebType {a:{fmt}} {unit}, {ref} {b:{fmt}} {unit}, "
            f"noise {noise:{fmt}} {unit}: {word}"
        )
        lines.append(
            f"| {label} | {cell(ours, unit, fmt)} | {cell(theirs, unit, fmt)} | {noise:{fmt}} {unit} | {word} |"
        )
    Path(table).write_text("\n".join(lines) + "\n", encoding="utf-8")
    return 1 if worse else 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:3]))
