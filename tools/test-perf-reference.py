"""Offline checks of tools/perf_reference.py, the stored reference keyboards' numbers (#684).

Windows `compare-table` checks live in `crates/sebtype-tools` (`cargo test -p sebtype-tools`).

python3 -I tools/test-perf-reference.py     prints a line per check; exit 0 when all pass
"""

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

sys.exit(1 if failed else 0)
