"""A reference keyboard's stored numbers, which the perf harnesses compare SebType with (#684).

The reference (Gboard on a phone, Fcitx5's Pinyin and fcitx5-mozc on Linux, Weixin IME and the Microsoft Japanese
IME on Windows) is measured once per device and kept in the repo, one file per platform and device:
android/perf/reference/<model>.tsv, pc/linux/perf-reference/<machine>.tsv, pc/windows/perf-reference/<device>.tsv.
Tab-separated, "#" starts a comment; each line's first column says what it holds:

  depends   <what> <value>   what the numbers depend on: the device, its OS build, the keyboard's version. A run
                             that finds another value measures the reference again.
  setting   <name> <value>   how the harness measures that keyboard there (the phone's key grid)
  measured  <what> <value>   date, harness commit (or PR) and runs
  row       <name> <version> <unit> <values> <label>
            values: each run's value (or each test field's), comma-separated, so the noise is known. version: the
            harness's version of how the row is measured; a harness that measures it another way bumps it, and
            the reference is measured again.
"""

import os
import statistics
from pathlib import Path

KINDS = ("depends", "setting", "measured")


def read(path):
    """-> ({kind: {name: value}} for depends, setting and measured; {row: (version, unit, [values], label)})"""
    meta, rows = {k: {} for k in KINDS}, {}
    with open(path, encoding="utf-8") as lines:
        for line in lines:
            f = line.rstrip("\n").split("\t")
            if f[0] in KINDS:
                meta[f[0]][f[1]] = f[2]
            elif f[0] == "row":
                rows[f[1]] = (f[2], f[3], [float(v) for v in f[4].split(",")], f[5])
    return meta, rows


def stale(path, depends, versions):
    """Why the stored reference can't be compared with ([] when it can): a changed depends value, or a row that
    is missing or was measured another way. depends: {what: value now}; versions: {row: its version now}.
    """
    try:
        meta, rows = read(path)
    except FileNotFoundError:
        return [f"no {path}"]
    why = [
        f"{k}: stored {meta['depends'].get(k, 'none')}, now {v}"
        for k, v in depends.items()
        if meta["depends"].get(k) != v
    ]
    for name, version in versions.items():
        if name not in rows:
            why.append(f"row {name}: not stored")
        elif rows[name][0] != version:
            why.append(
                f"row {name}: measured as version {rows[name][0]}, now {version}"
            )
    return why


def write(path, comment, depends, settings, measured, rows):
    """rows: [(name, version, unit, [values], label)]; comment: the file's leading comment lines."""
    lines = [f"# {c}" for c in comment]
    for kind, d in zip(KINDS, (depends, settings, measured)):
        lines += [f"{kind}\t{k}\t{v}" for k, v in d.items()]
    lines.append("# row\tname\tversion\tunit\tvalues\tlabel")
    for name, version, unit, values, label in rows:
        lines.append(
            f"row\t{name}\t{version}\t{unit}\t{','.join(f'{v:g}' for v in values)}\t{label}"
        )
    Path(path).parent.mkdir(exist_ok=True)  # a platform's first device
    # Whole or not at all: a run stopped while writing keeps the old file
    with open(f"{path}.part", "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")
    os.replace(f"{path}.part", path)


def compare(sebtype, reference):
    """The medians of each side's values, lower is better: SebType is worse when its median is above the
    reference's by more than the noise, the larger spread (max - min) of either side's values.
    -> (SebType's median, the reference's, noise, "worse" | "same" | "better")"""
    s, r = statistics.median(sebtype), statistics.median(reference)
    noise = max(max(sebtype) - min(sebtype), max(reference) - min(reference))
    return (
        s,
        r,
        noise,
        "worse" if s > r + noise else "better" if s < r - noise else "same",
    )
