"""Offline checks of tools/perf_reference.py, the stored reference keyboards' numbers (#684), and of Windows'
pc/windows/setup/compare-table.py against them (#685).

python3 -I tools/test-perf-reference.py     prints a line per check; exit 0 when all pass
"""

import contextlib
import importlib.util
import io
import sys
import tempfile
from pathlib import Path

# python3 -I drops the script's own folder from the path
sys.path.insert(0, str(Path(__file__).resolve().parent))
import perf_reference

failed = 0


def check(name, ok, got):
    global failed
    print(f"{'PASS' if ok else 'FAIL'} {name}{'' if ok else f': got {got!r}'}")
    failed += not ok


with tempfile.TemporaryDirectory() as d:
    path = f"{d}/ref.tsv"
    depends = {"device": "22011211C", "keyboard": "gboard 18.6.7"}
    perf_reference.write(
        path,
        ["a comment"],
        depends,
        {"KEY_ROWS": "124 177 232 286"},
        {"date": "2026-11-30"},
        [("en-text-p95", "1", "ms", [20.3, 27.1, 21.7], "EN key → text, p95")],
    )
    meta, rows = perf_reference.read(path)
    check(
        "round-trip",
        meta["setting"] == {"KEY_ROWS": "124 177 232 286"}
        and rows["en-text-p95"][2] == [20.3, 27.1, 21.7],
        (meta, rows),
    )
    versions = {"en-text-p95": "1"}
    got = perf_reference.stale(path, depends, versions)
    check("current", got == [], got)
    got = perf_reference.stale(path, {**depends, "keyboard": "gboard 18.7.0"}, versions)
    check(
        "new-keyboard-version",
        got == ["keyboard: stored gboard 18.6.7, now gboard 18.7.0"],
        got,
    )
    got = perf_reference.stale(path, depends, {"en-text-p95": "2"})
    check(
        "row-measured-another-way",
        got == ["row en-text-p95: measured as version 1, now 2"],
        got,
    )
    got = perf_reference.stale(path, depends, {**versions, "ja-text-p95": "1"})
    check("new-row", got == ["row ja-text-p95: not stored"], got)
    got = perf_reference.stale(f"{d}/none.tsv", depends, versions)
    check("no-file", got == [f"no {d}/none.tsv"], got)

# The noise is the larger spread of either side: SebType worse only past it
got = perf_reference.compare([22.0], [20.3, 27.1, 21.7])
check("within-noise", got[3] == "same" and abs(got[2] - 6.8) < 1e-9, got)
check("worse", perf_reference.compare([29.0], [20.3, 27.1, 21.7])[3] == "worse", None)
check(
    "better",
    perf_reference.compare([14.0, 15.0], [20.3, 27.1, 21.7])[3] == "better",
    None,
)
check(
    "own-spread-counts",
    perf_reference.compare([22.0, 40.0], [21.0, 21.5])[3] == "same",
    None,
)

# Windows: compare-table.py with the references stored or measured in the run (#685)
spec = importlib.util.spec_from_file_location(
    "compare_table",
    Path(__file__).resolve().parents[1] / "pc/windows/setup/compare-table.py",
)
table = importlib.util.module_from_spec(spec)
spec.loader.exec_module(table)
DEPENDS = [
    "TCSBackEnd",
    "build 20348.4052",
    "wetype 3.0.3.11",
    "imjptip 10.0.20348.3692",
]


def compare_run(logs, ime, r, passed=True, key_p50=5.0, base_kb=70000, typed_kb=80240):
    """A test.ps1 compare run's file: every row's key, own processes for all but the Microsoft Japanese IME."""
    v = {
        "base_host_private_kb": base_kb,
        "typed_host_private_kb": typed_kb,
        "key_p50_ms": key_p50,
        "key_p95_ms": 9,
        "keys": 100,
        "keys_changed_text": 90,
        "cold_key_p50_ms": 6,
        "cold_key_p95_ms": 10,
        "cold_keys": 30,
        "cold_keys_changed_text": 27,
        "first_key_ms": 40,
        "converts": 20,
        "converts_changed_text": 15,
        "convert_p50_ms": 3,
        "convert_p95_ms": 8,
        "own_procs": "" if ime == "msime" else "server",
        "own_private_kb": 0 if ime == "msime" else 102400,
    }
    Path(f"{logs}/compare-{ime}-r{r}.txt").write_text(
        "﻿" + "".join(f"{k}={x}\n" for k, x in v.items()), encoding="utf-8"
    )
    with open(f"{logs}/driver-results.txt", "a", encoding="utf-8") as f:
        f.write(f"{'PASS' if passed else 'FAIL'} compare-{ime}-r{r}: x\n")


def run_table(*args):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        code = table.main(*args)
    return code, out.getvalue().splitlines()


with tempfile.TemporaryDirectory() as d:
    ref, logs = f"{d}/TCSBackEnd.tsv", f"{d}/measured"
    Path(logs).mkdir()
    # A stale reference's run: the references are stored from it, with the median starting memory over every run
    for r in (1, 2, 3):
        compare_run(logs, "sebtype-zh", r, base_kb=70000 + r)
        compare_run(logs, "sebtype-ja", r)
        compare_run(
            logs, "weixin", r, passed=r != 3, key_p50=20 + r
        )  # r3 typed English
        compare_run(logs, "msime", r, base_kb=73000)
    code, lines = run_table(
        logs, f"{d}/m.md", ref, "measured", *DEPENDS, "abc123", "COMPARE_RUNS=3"
    )
    meta, rows = perf_reference.read(ref)
    check(
        "windows-measured-stored",
        lines[0].startswith("PASS compare-reference")
        and rows["zh-key-p50"][2] == [21.0, 22.0]  # the failed run left out
        and meta["depends"]["weixin"] == "wetype 3.0.3.11"
        and meta["measured"]["app-start-kb"] == "70000"
        and len(rows) == len(table.versions()),
        (lines[:2], meta, rows.get("zh-key-p50")),
    )
    got = table.stale(ref, *DEPENDS)
    check("windows-current", got == [], got)
    got = table.stale(ref, *DEPENDS[:2], "wetype 3.1", DEPENDS[3])
    check(
        "windows-new-ime",
        got == ["weixin: stored wetype 3.0.3.11, now wetype 3.1"],
        got,
    )
    # The versions not read (an ssh that failed): never "current"
    try:
        got = table.stale(ref, "TCSBackEnd")
    except ValueError:
        got = "refused"
    check("windows-versions-unread", got == "refused", got)

    # SebType alone against the stored references: its in-app memory less the stored base, not this run's
    alone = f"{d}/alone"
    Path(alone).mkdir()
    for r in (1, 2):
        compare_run(
            alone,
            "sebtype-zh",
            r,
            key_p50=30 + r,
            base_kb=60000,
            typed_kb=80240 + 1024 * r,
        )
        compare_run(alone, "sebtype-ja", r, base_kb=60000)
    compare_run(alone, "sebtype-zh", 3, passed=False, key_p50=99)
    code, lines = run_table(alone, f"{d}/a.md", ref)
    by = {l.split(":")[0]: l for l in lines}
    check(
        "windows-stored-worse",
        code == 1
        and "SebType 31.5 ms, Weixin IME 21.5 ms, noise 1.0 ms: worse"
        in by["FAIL compare-zh-key-p50"],
        by.get("FAIL compare-zh-key-p50"),
    )
    check(
        "windows-stored-base",
        "SebType 11.5 MB, Weixin IME 10.0 MB, noise 1.0 MB: worse"
        in by.get("FAIL compare-zh-in-app-memory", ""),
        [l for l in lines if "in-app" in l],
    )
    check(
        "windows-stored-says-so",
        Path(f"{d}/a.md")
        .read_text(encoding="utf-8")
        .startswith("The reference's runs: stored in TCSBackEnd.tsv (20"),
        Path(f"{d}/a.md").read_text(encoding="utf-8")[:80],
    )

    # A stale reference measured with too few runs isn't stored: the old file stays
    few = f"{d}/few"
    Path(few).mkdir()
    for r in (1, 2):
        compare_run(few, "sebtype-zh", r)
        compare_run(few, "sebtype-ja", r)
        compare_run(few, "weixin", r, passed=r == 1)
        compare_run(few, "msime", r)
    before = Path(ref).read_text(encoding="utf-8")
    code, lines = run_table(
        few, f"{d}/f.md", ref, "measured", *DEPENDS, "def456", "COMPARE_RUNS=2"
    )
    check(
        "windows-too-few-not-stored",
        lines[0].startswith("FAIL compare-reference: measured, but")
        and Path(ref).read_text(encoding="utf-8") == before,
        lines[:1],
    )
sys.exit(1 if failed else 0)
