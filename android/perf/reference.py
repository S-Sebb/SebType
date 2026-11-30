"""The phone's comparison rows: SebType against the stored reference keyboard (#684, tools/perf_reference.py).

python3 -I reference.py settings FILE                  the reference keyboard's perf.sh settings, NAME=value lines
python3 -I reference.py stale FILE DEVICE OS KEYBOARD  why FILE can't be compared with here, one reason a line
python3 -I reference.py write FILE DEVICE OS KEYBOARD HARNESS RUN_DIR...
                                                       FILE's rows from these perf.sh --compare runs of the
                                                       reference keyboard, its setting lines kept
python3 -I reference.py compare FILE RUN_DIR           SebType's --compare run against FILE: a tab-separated line
                                                       a row (name, label, SebType, reference, noise, verdict),
                                                       then SebType's 中 correction redraw ("not compared"), then
                                                       "crashes" with the typing traces' sum

A RUN_DIR is a perf.sh --compare run's run/ folder, with COMPARE_ZH=1 COMPARE_JA=1. Typing rows have a value per
test field (RUNS a set; fast and long type one), the rest one per run. A row's version is how perf.sh measures
it: bump it when a change to perf.sh, keys.sql or opens.sql measures that row another way.
"""

import csv
import datetime
import statistics
import sys
from pathlib import Path

# python3 -I drops the script's own folder from the path
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
import perf_reference

COMMENT = [
    "The reference keyboard's numbers on this phone, which android/perf/perf.sh --compare compares SebType with (#684).",
    "perf.sh measures it again (and rewrites this file, to be committed) when a depends line or a row's version no",
    "longer matches, or with PERF_REFERENCE=1. Its setting lines say how: they are kept, and a new phone's file starts",
    "with them alone. Typing rows hold one value per test field, the rest one per run (android/perf/reference.py).",
]


def out(work, phase):
    try:
        lines = (work / f"{phase}.out").read_text(encoding="utf-8").split("\n")
    except FileNotFoundError:
        return {}
    return dict(l.split("=", 1) for l in lines if "=" in l)


def fields(work, phase):
    """The phase's keys.sql rows, one list per test field: perf.sh checked each field got all its taps."""
    rows = list(csv.DictReader((work / f"{phase}.csv").open(encoding="utf-8")))
    n = len(out(work, phase)["typed"].split(","))
    size = len(rows) // n
    return [rows[i * size : (i + 1) * size] for i in range(n)]


def pct(p, column):
    def value(rows):
        v = sorted(float(r[column]) for r in rows if r[column] not in ("", "[NULL]"))
        if (
            not v
        ):  # a field without this time: the row isn't measured, the others still are
            raise ValueError(f"no {column} in a test field")
        return (
            statistics.median(v)
            if p == 50
            else v[min(len(v) - 1, round(p / 100 * (len(v) - 1)))]
        )

    return value


def late(rows):  # % of the frames late because of the app (frame timeline)
    return (
        100
        * sum(int(r["app_jank"]) for r in rows)
        / max(1, sum(int(r["frames"]) for r in rows))
    )


def per_field(phase, of):
    return lambda work: [of(rows) for rows in fields(work, phase)]


def per_run(phase, key, scale=1):
    return lambda work: [int(out(work, phase)[key]) / scale]


SETS = [  # phase, label
    ("zh", "中 (700 ms a key)"),
    ("ja", "日 (700 ms a key)"),
    ("ja-fast", "日 fast (100 ms a key)"),
    ("en", "EN (700 ms a key)"),
    ("fast", "Fast typing (100 ms a key)"),
    ("long", "Long field (20,000 characters, 100 ms a key)"),
]
# name, version, unit, label, a run's values from its run/ folder
ROWS = []
for phase, label in SETS:
    for what, column, text in (
        ("handle", "handle_ms", "key handling (main thread)"),
        ("text", "text_ms", "key → text on screen"),
        ("idle", "settle_ms", "key → keyboard idle"),
    ):
        if phase == "zh" and what == "text":  # 中 commits text at a space only
            continue
        # 2: SebType's 中 idle stops before a correction's redraw (#687); the reference has none, its values hold
        zh_idle = phase == "zh" and what == "idle"
        for p in (50, 95):
            ROWS.append(
                (
                    f"{phase}-{what}-p{p}",
                    "2" if zh_idle else "1",
                    "ms",
                    f"{label}: {'key → first list idle' if zh_idle else text}, p{p}",
                    per_field(phase, pct(p, column)),
                )
            )
    ROWS.append(
        (
            f"{phase}-late",
            "1",
            "%",
            f"{label}: frames late because of the app",
            per_field(phase, late),
        )
    )
for phase, label in (
    ("warm-open", "Keyboard open, warm"),
    ("cold-open", "Keyboard open, cold"),
):
    for p in (50, 95):
        ROWS.append(
            (f"{phase}-p{p}", "1", "ms", f"{label}, p{p}", per_run(phase, f"p{p}_ms"))
        )
for phase, key, label in (
    ("idle", "pss_idle_kb", "idle, fresh process"),
    ("zh", "pss_kb", "after 中"),
    ("ja", "pss_kb", "after 中 and then 日"),
    ("en", "pss_kb", "after EN, all three used"),
    ("fast", "pss_kb", "after fast EN, all three used"),
    ("cold-open", "pss_idle_kb", "idle, fresh process after the cold opens"),
):
    ROWS.append(
        (f"pss-{phase}", "1", "MB", f"Memory (PSS) {label}", per_run(phase, key, 1024))
    )
ROWS.append(("apk", "1", "MB", "APK size", per_run("compare-setup", "apk_mb")))


def depends(device, os, keyboard):
    return {"device": device, "os": os, "keyboard": keyboard}


cmd, path = sys.argv[1], sys.argv[2]
if cmd == "settings":
    meta, _ = perf_reference.read(path)
    print("\n".join(f"{k}={v}" for k, v in meta["setting"].items()))
elif cmd == "stale":
    versions = {name: version for name, version, *_ in ROWS}
    print("\n".join(perf_reference.stale(path, depends(*sys.argv[3:6]), versions)))
elif cmd == "write":
    harness, dirs = sys.argv[6], [Path(d) for d in sys.argv[7:]]
    meta, _ = perf_reference.read(path)
    runs = {out(d, "en")["typed"].count(",") + 1 for d in dirs}
    measured = {
        "date": datetime.date.today().isoformat(),
        "harness": harness,
        "runs": f"{len(dirs)} perf.sh --compare runs, RUNS={'/'.join(map(str, sorted(runs)))}",
    }
    rows = [
        (n, v, u, [x for d in dirs for x in values(d)], label)
        for n, v, u, label, values in ROWS
    ]
    perf_reference.write(
        path, COMMENT, depends(*sys.argv[3:6]), meta["setting"], measured, rows
    )
elif cmd == "compare":
    work = Path(sys.argv[3])
    _, stored = perf_reference.read(path)
    for name, _, unit, label, values in ROWS:
        try:
            s, r, noise, verdict = perf_reference.compare(values(work), stored[name][2])
        except (
            FileNotFoundError,
            KeyError,
            ValueError,
        ):  # its phase failed or didn't run: perf.sh's FAIL says why
            print(f"{name}\t{label}\t–\t–\t–\tnot measured")
            continue
        print(
            f"{name}\t{label}\t{s:.1f} {unit}\t{r:.1f} {unit}\t±{noise:.1f} {unit}\t{verdict}"
        )
    # 中's correction redraw comes only once typing pauses (#478), and the reference has none to compare with (#687)
    try:
        keys = [r for rows in fields(work, "zh") for r in rows]
        fixed = [r for r in keys if r["fix_ms"] not in ("", "[NULL]")]
        value = (
            f"{pct(50, 'fix_ms')(fixed):.1f} / {pct(95, 'fix_ms')(fixed):.1f} ms, {len(fixed)} of {len(keys)} keys"
            if fixed
            else f"none of {len(keys)} keys"
        )
    except (FileNotFoundError, KeyError):
        value = "–"
    print(
        f"zh-fix\t中 (700 ms a key): correction redraw after a 300 ms pause, key → idle p50 / p95\t{value}\t–\t–\tnot compared"
    )
    crashes = sum(int(out(work, p).get("crashes", 0)) for p, _ in SETS)
    print(f"crashes\t{crashes}")
