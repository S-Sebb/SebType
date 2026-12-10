# perf.sh's rows from perf-sebtype.py's runs (#659, #666, #789):
#   python3 perf-compare.py stale <reference.tsv> <machine> <os> <keyboards>
#   python3 perf-compare.py <work> <runs> <perf-baseline.tsv> <reference.tsv> <machine> <os> <keyboards> <commit> \
#     <model bytes> [write] [measured]
# Like for like (Decisions #2 2026-11-29) with the reference keyboards' numbers stored for the machine
# (perf-reference/<machine>.tsv, #684, tools/perf_reference.py): the medians of the runs' values; SebType is worse
# when its median is above the reference's by more than the noise, the larger spread (max - min) of SebType's runs
# and the stored ones. "stale" prints why the stored reference can't be compared with (another OS, keyboard
# version, or a row measured another way: bump a row's version when a change measures it another way), one reason a
# line; perf.sh then runs the reference too, and "measured" compares with those runs and stores them.
# The 中文 model's own cost: each run's value with the model less the same run's without it, the median,
# against 0.3.0's on the same machine; it grew when it is above by more than the larger noise of the two.
# "write" puts this run's cost in the baseline file in place of the machine's, unless a run's model didn't
# load: with it Fcitx5's RSS grows by more than chinese.gguf's size (its weights and buffers), without it
# the costs would all be about 0, and smaller than 0.3.0's.
# Prints a tab-separated line per row: ref, name, label, SebType, reference, noise, verdict; model, name,
# label, with the model, without, the cost, 0.3.0's, noise, verdict; or loaded, the runs' RSS costs, -, verdict.
import datetime
import statistics
import sys
from pathlib import Path

# python3 -I drops the script's own folder from the path
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
import perf_reference

COMMENT = [
    "Fcitx5's Pinyin and fcitx5-mozc on this machine, which pc/linux/perf.sh compares SebType with (#684): each",
    "row's value per private Fcitx5 run. perf.sh measures them again (and rewrites this file, to be committed) when",
    "a depends line or a row's version no longer matches, or with PERF_REFERENCE=1 (pc/linux/perf-compare.py).",
]


def load(which, run):
    return dict(
        line.strip().split("=", 1)
        for line in open(f"{work}/sebtype-{which}-{run}.out")
        if "=" in line
    )


def key(lang, p):
    def value(d):
        v = sorted(int(x) for x in d[f"{lang}_keys_us"].split(","))
        return v[min(len(v) - 1, round(p * (len(v) - 1)))] / 1000

    return value


def mb(name):
    return lambda d: int(d[name]) / 1024


compared = [  # name, version, label, unit, SebType's variant, a run's value
    (
        "zh-key-p50",
        "1",
        "中文 key → box, p50, Pinyin alone",
        "ms",
        "sebtype-pinyin",
        key("zh", 0.5),
    ),
    (
        "zh-key-p95",
        "1",
        "中文 key → box, p95, Pinyin alone",
        "ms",
        "sebtype-pinyin",
        key("zh", 0.95),
    ),
    ("ja-key-p50", "1", "日本語 key → box, p50", "ms", "sebtype", key("ja", 0.5)),
    ("ja-key-p95", "1", "日本語 key → box, p95", "ms", "sebtype", key("ja", 0.95)),
    ("rss-start", "1", "RSS at start", "MB", "sebtype", mb("start_rss_kb")),
    (
        "rss-zh-ja",
        "1",
        "RSS after 中文 and 日本語, without the model",
        "MB",
        "sebtype-pinyin",
        mb("ja_rss_kb"),
    ),
    (
        "rss-first-peak",
        "1",
        "Peak RSS, first start (the model loading too)",
        "MB",
        "sebtype",
        mb("first_hwm_kb"),
    ),
]


def depends(machine, os, keyboards):
    return {"machine": machine, "os": os, "keyboards": keyboards}


if sys.argv[1] == "stale":
    versions = {name: version for name, version, *_ in compared}
    print(
        "\n".join(perf_reference.stale(sys.argv[2], depends(*sys.argv[3:6]), versions))
    )
    sys.exit()

work, runs, baseline, reference, machine, os, keyboards, commit = (
    sys.argv[1],
    int(sys.argv[2]),
    *sys.argv[3:9],
)
model_mb = int(sys.argv[9]) / 2**20
write, measured = "write" in sys.argv[10:], "measured" in sys.argv[10:]
data = {
    w: [load(w, r) for r in range(1, runs + 1)]
    for w in ("sebtype", "sebtype-pinyin") + (("reference",) if measured else ())
}
if measured:
    perf_reference.write(
        reference,
        COMMENT,
        depends(machine, os, keyboards),
        {},
        {
            "date": datetime.date.today().isoformat(),
            "harness": commit,
            "runs": f"FCITX_RUNS={runs}",
        },
        [
            (n, v, u, [value(d) for d in data["reference"]], label)
            for n, v, label, u, _, value in compared
        ],
    )
stored = perf_reference.read(reference)[1]
for name, _, label, unit, which, value in compared:
    ms, mr, noise, verdict = perf_reference.compare(
        [value(d) for d in data[which]], stored[name][2]
    )
    print(
        f"ref\t{name}\t{label}\t{ms:.1f} {unit}\t{mr:.1f} {unit}\t±{noise:.1f} {unit}\t{verdict}"
    )

model = [
    ("model-zh-p50", "中文 key → box, p50", "ms", key("zh", 0.5)),
    ("model-zh-p95", "中文 key → box, p95", "ms", key("zh", 0.95)),
    ("model-rss", "RSS after 中文 and 日本語", "MB", mb("ja_rss_kb")),
    (
        "model-zh-cpu",
        "sebtype-im's CPU time while 中文 is typed",
        "ms",
        lambda d: int(d["zh_cpu_ms"]),
    ),
]
# The baseline: machine, row, value, noise, date, commit; comment lines start with #.
lines = [line.rstrip("\n").split("\t") for line in open(baseline) if line.strip()]
base = {
    (l[0], l[1]): (float(l[2]), float(l[3])) for l in lines if not l[0].startswith("#")
}
new = []
for name, label, unit, value in model:
    with_, without = (
        [value(d) for d in data[w]] for w in ("sebtype", "sebtype-pinyin")
    )
    cost = [a - b for a, b in zip(with_, without)]
    m, noise = statistics.median(cost), max(cost) - min(cost)
    new.append(
        [
            machine,
            name,
            f"{m:.1f}",
            f"{noise:.1f}",
            datetime.date.today().isoformat(),
            commit,
        ]
    )
    was, verdict = "–", "no baseline"
    if (machine, name) in base:
        b, bnoise = base[machine, name]
        noise = max(noise, bnoise)
        was, verdict = (
            f"{b:.1f} {unit}",
            "grew" if m > b + noise else "smaller" if m < b - noise else "same",
        )
    print(
        f"model\t{name}\t{label}\t{statistics.median(with_):.1f} {unit}\t{statistics.median(without):.1f} {unit}\t"
        f"{m:.1f} {unit}\t{was}\t±{noise:.1f} {unit}\t{verdict}"
    )
rss = [
    (int(a["ja_rss_kb"]) - int(b["ja_rss_kb"])) / 1024
    for a, b in zip(data["sebtype"], data["sebtype-pinyin"])
]
loaded = min(rss) > model_mb
print(
    f"loaded\t{', '.join(f'{x:.1f}' for x in rss)} MB, chinese.gguf {model_mb:.1f} MB\t-\t{'yes' if loaded else 'no'}"
)
if write and loaded:
    kept = [l for l in lines if l[0].startswith("#") or l[0] != machine]
    open(baseline, "w").write("".join("\t".join(l) + "\n" for l in kept + new))
