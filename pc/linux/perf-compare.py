# perf.sh's rows from perf-fcitx5.py's runs (#659, #666):
#   python3 perf-compare.py <work> <runs> <perf-baseline.tsv> <machine> <commit> <model bytes> [write]
# Like for like with the reference (Decisions #2 2026-11-29): the medians of the runs' values; SebType is worse
# when its median is above the reference's by more than the noise, the larger spread (max - min) of either's
# runs. The 中文 model's own cost: each run's value with the model less the same run's without it, the median,
# against 0.3.0's on the same machine; it grew when it is above by more than the larger noise of the two.
# "write" puts this run's cost in the baseline file in place of the machine's, unless a run's model didn't
# load: with it Fcitx5's RSS grows by more than chinese.gguf's size (its weights and buffers), without it
# the costs would all be about 0, and smaller than 0.3.0's.
# Prints a tab-separated line per row: ref, name, label, SebType, reference, noise, verdict; model, name,
# label, with the model, without, the cost, 0.3.0's, noise, verdict; or loaded, the runs' RSS costs, -, verdict.
import datetime
import statistics
import sys

work, runs, baseline, machine, commit = sys.argv[1], int(sys.argv[2]), *sys.argv[3:6]
model_mb = int(sys.argv[6]) / 2**20
write = sys.argv[7:] == ["write"]


def load(which, run):
    return dict(
        line.strip().split("=", 1)
        for line in open(f"{work}/fcitx5-{which}-{run}.out")
        if "=" in line
    )


def key(lang, p):
    def value(d):
        v = sorted(int(x) for x in d[f"{lang}_keys_us"].split(","))
        return v[min(len(v) - 1, round(p * (len(v) - 1)))] / 1000

    return value


def mb(name):
    return lambda d: int(d[name]) / 1024


data = {
    w: [load(w, r) for r in range(1, runs + 1)]
    for w in ("sebtype", "sebtype-rime", "reference")
}
compared = [  # name, label, unit, SebType's variant, a run's value
    (
        "zh-key-p50",
        "中文 key → box, p50, Rime alone",
        "ms",
        "sebtype-rime",
        key("zh", 0.5),
    ),
    (
        "zh-key-p95",
        "中文 key → box, p95, Rime alone",
        "ms",
        "sebtype-rime",
        key("zh", 0.95),
    ),
    ("ja-key-p50", "日本語 key → box, p50", "ms", "sebtype", key("ja", 0.5)),
    ("ja-key-p95", "日本語 key → box, p95", "ms", "sebtype", key("ja", 0.95)),
    ("rss-start", "RSS at start", "MB", "sebtype", mb("start_rss_kb")),
    (
        "rss-zh-ja",
        "RSS after 中文 and 日本語, without the model",
        "MB",
        "sebtype-rime",
        mb("ja_rss_kb"),
    ),
    (
        "rss-first-peak",
        "Peak RSS, first start (the model loading too)",
        "MB",
        "sebtype",
        mb("first_hwm_kb"),
    ),
]
for name, label, unit, which, value in compared:
    s, r = ([value(d) for d in data[w]] for w in (which, "reference"))
    noise = max(max(s) - min(s), max(r) - min(r))
    ms, mr = statistics.median(s), statistics.median(r)
    verdict = "worse" if ms > mr + noise else "better" if ms < mr - noise else "same"
    print(
        f"ref\t{name}\t{label}\t{ms:.1f} {unit}\t{mr:.1f} {unit}\t±{noise:.1f} {unit}\t{verdict}"
    )

model = [
    ("model-zh-p50", "中文 key → box, p50", "ms", key("zh", 0.5)),
    ("model-zh-p95", "中文 key → box, p95", "ms", key("zh", 0.95)),
    ("model-rss", "RSS after 中文 and 日本語", "MB", mb("ja_rss_kb")),
    (
        "model-zh-cpu",
        "Fcitx5's CPU time while 中文 is typed",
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
    with_, without = ([value(d) for d in data[w]] for w in ("sebtype", "sebtype-rime"))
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
    for a, b in zip(data["sebtype"], data["sebtype-rime"])
]
loaded = min(rss) > model_mb
print(
    f"loaded\t{', '.join(f'{x:.1f}' for x in rss)} MB, chinese.gguf {model_mb:.1f} MB\t-\t{'yes' if loaded else 'no'}"
)
if write and loaded:
    kept = [l for l in lines if l[0].startswith("#") or l[0] != machine]
    open(baseline, "w").write("".join("\t".join(l) + "\n" for l in kept + new))
