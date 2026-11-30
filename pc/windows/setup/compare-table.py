#!/usr/bin/env python3
"""SebType next to its reference input methods on Windows (#659, #674: Weixin IME for 中文): the side-by-side table of test.ps1's
-Only compare runs (compare-<ime>-r<n>.txt, key=value lines) whose typing step passed (driver-results.txt),
and one PASS or FAIL line per row.

    compare-table.py stale <reference.tsv> <device> <windows> <weixin> <msime>
    compare-table.py <logs folder> <table.md> <reference.tsv> [measured <device> <windows> <weixin> <msime> <harness> <runs>]

The references' numbers are stored per device (pc/windows/perf-reference/<device>.tsv, #685, the format of
tools/perf_reference.py), so a run measures SebType alone and compares it with them. "stale" prints why the
stored numbers can't be compared with (another Windows build or IME version, or a row measured another way:
bump a row's version below when a change measures it another way), one reason a line; test-tcsbackend.sh
then runs the references too, and "measured" compares with this run's reference runs and stores them, when
every row has 2 or more.

Every row is lower-is-better and is taken over the runs: each side's value is the median of its runs, and
the row's noise is the larger of the two sides' run-to-run spreads (slowest run minus fastest), SebType's in
this run and the reference's stored ones. SebType is worse when its median is above the reference's by more
than the noise, better when below by more, else the same (Decisions #2, 2026-11-29: SebType ships when no row
is worse). Exit 0 when no row is worse.
"""

import datetime
import statistics
import sys
from pathlib import Path

# python3 -I drops the script's own folder from the path
sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "tools"))
import perf_reference

PAIRS = {  # language: (SebType's, the reference's, its name)
    "中文": ("sebtype-zh", "weixin", "Weixin IME"),
    "日本語": ("sebtype-ja", "msime", "Microsoft Japanese IME"),
}
# Version 2 (#689): the keys typed in the session (TsfHost.Type), not through FreeRDP over the VPN.
KEY_ROWS = [  # (row id, version, label, key in the run's file, unit)
    ("key-p50", "2", "per key p50, all passes", "key_p50_ms", "ms"),
    ("key-p95", "2", "per key p95, all passes", "key_p95_ms", "ms"),
    (
        "missed",
        "2",
        "keys missed (no change before the next key), all passes",
        "missed_pct",
        "%",
    ),
    ("cold-p50", "2", "per key p50, cold first pass", "cold_key_p50_ms", "ms"),
    ("cold-p95", "2", "per key p95, cold first pass", "cold_key_p95_ms", "ms"),
    ("cold-missed", "2", "keys missed, cold first pass", "cold_missed_pct", "%"),
    ("first-key", "2", "first key in a fresh app", "first_key_ms", "ms"),
]
JA_ROWS = [
    ("convert-p50", "2", "conversion (Space) p50", "convert_p50_ms", "ms"),
    ("convert-p95", "2", "conversion (Space) p95", "convert_p95_ms", "ms"),
    ("convert-missed", "2", "conversions missed", "convert_missed_pct", "%"),
]
# The memory rows' versions; a change to TsfHost.cs that changes the app's own memory measures them another way.
MEMORY_VERSION = "1"
# The missed share: the keys that changed no text before the next key are left out of the percentiles,
# so a slow tail shows here instead (#659).
MISSED = {
    "missed_pct": ("keys", "keys_changed_text"),
    "cold_missed_pct": ("cold_keys", "cold_keys_changed_text"),
    "convert_missed_pct": ("converts", "converts_changed_text"),
}
DEPENDS = ("device", "windows", "weixin", "msime")
COMMENT = [
    "Weixin IME (中文) and the Microsoft Japanese IME (日本語) on this device, which pc/windows/setup/test-tcsbackend.sh",
    "compares SebType with (#685): each row's value per compare run whose typing step passed (own-process and",
    "both-languages rows: per round). It measures them again (and rewrites this file, to be committed) when a",
    "depends line or a row's version no longer matches, or with PERF_REFERENCE=1 (pc/windows/setup/compare-table.py).",
    "app-start-kb: the app's private memory before any input method, the median over the measuring run's compare",
    "runs; every in-app value, SebType's in later runs too, is the app's private memory after typing less it.",
]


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
    # that jump in the row (#674). One base for both sides is the same as comparing the memory after typing,
    # so a stored reference keeps the base it was measured with, and SebType's later runs subtract it too.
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


def measure(logs, side, b):
    """One side's rows: [(row, version, label, unit, [values], whose)]; side 0 is SebType, 1 the references."""
    rs = {lang: runs(logs, imes[side], b) for lang, imes in PAIRS.items()}
    rows = []
    for lang, r in rs.items():
        lid, ref = PAIRS[lang][0][8:], PAIRS[lang][2]
        for rid, version, label, key, unit in KEY_ROWS + (
            JA_ROWS if lang == "日本語" else []
        ):
            rows.append(
                (f"{lid}-{rid}", version, f"{lang} {label}", unit, values(r, key), ref)
            )
        # Not values(): an app that gave back memory has a negative growth, a value like any other.
        mb = [
            int(x["in_app_private_kb"]) / 1024
            for x in r.values()
            if "in_app_private_kb" in x
        ]
        rows.append(
            (
                f"{lid}-in-app-memory",
                MEMORY_VERSION,
                f"{lang} in the app (private, after typing − the app's starting memory)",
                "MB",
                mb,
                ref,
            )
        )

    # All three languages in use: both languages' in-app parts and the input methods' own processes, per round.
    zh, ja = rs.values()
    kb = lambda r, k: int(r.get(k) or 0)
    own, total = [], []
    for n in sorted(set(zh) & set(ja)):
        if side == 0:
            # SebType's 中文 and 日本語 share one sebtype-server, measured after each round's 日本語 run.
            found = (zh[n], ja[n])
            mine = max(kb(zh[n], "own_private_kb"), kb(ja[n], "own_private_kb"))
        else:
            # The Microsoft Japanese IME runs inside the app: Weixin IME's processes are the only own ones.
            found = (zh[n],)
            mine = kb(zh[n], "own_private_kb") + kb(ja[n], "own_private_kb")
        # A round counts only with the own processes found: none would read as 0 MB.
        if all("in_app_private_kb" in r[n] for r in (zh, ja)) and all(
            r.get("own_procs") for r in found
        ):
            own.append(mine / 1024)
            total.append(
                (mine + kb(zh[n], "in_app_private_kb") + kb(ja[n], "in_app_private_kb"))
                / 1024
            )
    whose = "the references"
    rows.append(
        (
            "own-process-memory",
            MEMORY_VERSION,
            "own processes (private): SebType's sebtype-server, Weixin IME's wetype_*",
            "MB",
            own,
            whose,
        )
    )
    rows.append(
        (
            "all-languages-memory",
            MEMORY_VERSION,
            "both languages in use: own processes and both in-app parts",
            "MB",
            total,
            whose,
        )
    )
    return rows


def versions():
    """{row: its version now}, the rows measure() gives."""
    out = {}
    for lang, (ours, _, _) in PAIRS.items():
        for rid, version, *_ in KEY_ROWS + (JA_ROWS if lang == "日本語" else []):
            out[f"{ours[8:]}-{rid}"] = version
        out[f"{ours[8:]}-in-app-memory"] = MEMORY_VERSION
    out["own-process-memory"] = out["all-languages-memory"] = MEMORY_VERSION
    return out


def cell(values, unit):
    """The median, the range and the number of runs it is over."""
    m = statistics.median(values)
    return f"{m:.1f} {unit} ({min(values):.1f}–{max(values):.1f}, {len(values)} runs)"


def main(logs, table, reference, *measured):
    if measured:
        # This run measured the references too: compared with them, and stored when every row has 2 or more runs.
        _, *depends, harness, nruns = measured
        depends = dict(zip(DEPENDS, depends, strict=True))
        b = base(logs)
        theirs = measure(logs, 1, b)
        short = [f"{name} ({len(v)})" for name, _, _, _, v, _ in theirs if len(v) < 2]
        if short:
            print(
                f"FAIL compare-reference: measured, but {reference} not written: runs with a value under 2 in "
                + ", ".join(short)
            )
        else:
            perf_reference.write(
                reference,
                COMMENT,
                depends,
                {},
                {
                    "date": datetime.date.today().isoformat(),
                    "harness": harness,
                    "runs": nruns,
                    "app-start-kb": b,
                },
                [
                    (name, ver, unit, v, label)
                    for name, ver, label, unit, v, _ in theirs
                ],
            )
            print(f"PASS compare-reference: measured; {reference} rewritten: commit it")
        source = "measured in this run"
        stored = {name: v for name, _, _, _, v, _ in theirs}
    else:
        meta, rows = perf_reference.read(reference)
        b = int(meta["measured"]["app-start-kb"])
        stored = {name: v for name, (_, _, v, _) in rows.items()}
        m = meta["measured"]
        source = f"stored in {Path(reference).name} ({m['date']}, harness {m['harness']}, {m['runs']})"

    worse = False
    lines = [
        f"The reference's runs: {source}.",
        "",
        "| Row | SebType | Reference | Noise | SebType is |",
        "|---|---|---|---|---|",
    ]
    for name, _, label, unit, ours, whose in measure(logs, 0, b):
        theirs = stored[name]
        if len(ours) < 2 or len(theirs) < 2:
            print(
                f"FAIL compare-{name}: {len(ours)} SebType and {len(theirs)} {whose} runs with a value, 2 or more each needed"
            )
            lines.append(
                f"| {label} | {len(ours)} runs | {len(theirs)} runs | – | not measured |"
            )
            worse = True
            continue
        a, r, noise, word = perf_reference.compare(ours, theirs)
        worse |= word == "worse"
        print(
            f"{'FAIL' if word == 'worse' else 'PASS'} compare-{name}: SebType {a:.1f} {unit}, {whose} {r:.1f} {unit}, "
            f"noise {noise:.1f} {unit}: {word}"
        )
        lines.append(
            f"| {label} | {cell(ours, unit)} | {cell(theirs, unit)} | {noise:.1f} {unit} | {word} |"
        )
    Path(table).write_text("\n".join(lines) + "\n", encoding="utf-8")
    return 1 if worse else 0


def stale(reference, *depends):
    """Why the stored references can't be compared with; every depends value is needed, so that one not read
    can't leave the stored numbers unchecked."""
    return perf_reference.stale(
        reference, dict(zip(DEPENDS, depends, strict=True)), versions()
    )


if __name__ == "__main__":
    if sys.argv[1] == "stale":
        print("\n".join(stale(*sys.argv[2:])))
        sys.exit()
    sys.exit(main(*sys.argv[1:]))
