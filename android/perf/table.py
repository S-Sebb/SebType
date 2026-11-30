"""Turns a android/perf/perf.sh run into one Markdown table (printed).

python3 -I table.py WORK_DIR RESULTS_FILE
"""

import csv
import io
import statistics
import sys
from pathlib import Path

work, results = Path(sys.argv[1]), Path(sys.argv[2])


def read(path):
    return path.read_text(encoding="utf-8")


def out(phase):
    try:
        lines = read(work / f"{phase}.out").split("\n")
    except FileNotFoundError:
        return {}
    return dict(l.split("=", 1) for l in lines if "=" in l)


def rows(phase, kind=""):  # kind ".jobs": jobs.sql's rows
    try:
        return list(csv.DictReader(io.StringIO(read(work / f"{phase}{kind}.csv"))))
    except FileNotFoundError:
        return []


def column(phase, name):
    return [
        float(r[name]) for r in rows(phase) if r.get(name) not in (None, "", "[NULL]")
    ]


def p(values, unit="ms"):  # "median / p95"
    if not values:
        return "–"
    v = sorted(values)
    return f"{statistics.median(v):.0f} / {v[min(len(v) - 1, round(0.95 * (len(v) - 1)))]:.0f} {unit}"


def mb(kb):
    return f"{int(kb) / 1024:.0f} MB" if kb else "–"


status = {}
for line in read(results).splitlines():
    word, _, rest = line.partition(" ")
    status[rest.split(":")[0].strip()] = word


def row(metric, value, phase=None, note=""):
    s = status.get(phase, "") if phase else ""
    if s in ("FAIL", "SKIP") or (phase and not s):
        value = s or "not run"
    print(f"| {metric} | {value} | {note} |")


i, fo, en, zd, zh, ja, wo, co, sz = (
    out(x)
    for x in (
        "install",
        "first-open",
        "en",
        "zh-deploy",
        "zh",
        "ja",
        "warm-open",
        "cold-open",
        "sizes",
    )
)
fast, long_ = out("fast"), out("long")

print("| Metric | Value | Notes |")
print("|---|---|---|")
row("APK size", f"{out('apk').get('size_mb', '–')} MB", "apk")
row(
    "Installed: code / internal data / external data",
    f"{sz.get('code_mb', '–')} / {sz.get('data_mb', '–')} / {sz.get('external_mb', '–')} MB",
    "sizes",
    "after the whole run; Rime's files are internal data since #32 (root shell only: emulator)",
)
row("Memory (PSS) idle, first open, EN", mb(fo.get("pss_idle_kb")), "first-open")
row("Memory (PSS) after typing EN", mb(en.get("pss_kb")), "en", "model loaded")
row(
    "Memory (RSS) peak, first open with Chinese setup",
    mb(zd.get("rss_peak_kb")),
    "zh-deploy",
    "the process's peak RSS (VmHWM): its first open sets 中文 up; RSS counts shared pages in full",
)
row("Memory (PSS) after typing 中", mb(zh.get("pss_kb")), "zh")
row(
    "Memory (PSS) after typing 日",
    mb(ja.get("pss_kb")),
    "ja",
    "right after 中: Rime still loaded",
)
row(
    "Memory (PSS) in 日 alone",
    mb(out("ja-alone").get("pss_kb")),
    "ja-alone",
    "only Mozc: Rime stopped after 中 was left",
)
row(
    "Memory (PSS) after fast typing EN",
    mb(out("fast").get("pss_kb")),
    "fast",
    "right after 中 and 日",
)
row(
    "Memory (PSS) idle in EN after that",
    mb(out("unload").get("pss_kb")),
    "unload",
    "idle engines unloaded",
)
row("Memory (PSS) idle, fresh process, EN", mb(co.get("pss_idle_kb")), "cold-open")
row(
    "Keyboard open, first after install",
    f"{fo.get('open_ms', '–')} ms",
    "first-open",
    "field's first frame → keyboard's first frame",
)
row(
    "Keyboard open, warm, median / p95",
    f"{wo.get('p50_ms', '–')} / {wo.get('p95_ms', '–')} ms",
    "warm-open",
    f"hide, tap the field → keyboard's first frame; n={wo.get('n', 0)}",
)
row(
    "Keyboard open, cold, median / p95",
    f"{co.get('p50_ms', '–')} / {co.get('p95_ms', '–')} ms",
    "cold-open",
    f"switch back from another keyboard, process start → keyboard's first frame; n={co.get('n', 0)}",
)
row(
    "Chinese first-run setup (install + Rime check)",
    f"{zd.get('setup_ms', '–')} ms (install {zd.get('install_ms', '–')} ms), "
    f"{zd.get('built_on_device', '–')} files compiled on the device",
    "zh-deploy",
    "" if "built_on_device" in zd else "files compiled: root shell only (emulator)",
)
for lang, d, name in (("en", en, "EN"), ("zh", zh, "中"), ("ja", ja, "日")):
    n = f"{d.get('keys', 0)} keys"
    row(
        f"{name} key handling (main thread), median / p95",
        p(column(lang, "handle_ms")),
        lang,
        n,
    )
    if lang != "zh":
        row(
            f"{name} key → text on screen, median / p95",
            p(column(lang, "text_ms")),
            lang,
        )
    row(
        f"{name} key → candidates drawn, median / p95",
        p(column(lang, "cand_ms")),
        lang,
        "frame that drew the last new list before the next key",
    )
    row(
        f"{name} key → first candidates drawn, median / p95",
        p(column(lang, "first_ms")),
        lang,
        "frame that drew the key's first new list (中 can redraw it after a pause, #478)",
    )
    row(
        f"{name} key → {'first list' if lang == 'zh' else 'keyboard'} idle, median / p95",
        p(column(lang, "settle_ms")),
        lang,
        "last keyboard frame before the next key (700 ms apart), incl. key preview animation"
        + (", or before a correction's redraw" if lang == "zh" else ""),
    )
# 中 weighs typo corrections once typing pauses for 300 ms (#478) and redraws the list when one wins (#687)
fixed = column("zh", "fix_ms")
row(
    "中 correction redraw: key → keyboard idle, median / p95",
    p(fixed),
    "zh",
    f"{len(fixed)} of {zh.get('keys', 0)} keys; only after a pause in typing",
)
# The English model's rankings and what each space found (#320): the "SebType rank" and "SebType space"
# trace sections: each job's own time from jobs.sql, the spaces per key from keys.sql.
for name, ph in (("EN", "en"), ("Fast typing", "fast"), ("Long field", "long")):
    for job, what in (
        ("rank", "ranking of the letters typed"),
        ("next", "next words, which a ranking waits behind"),
    ):
        times = [float(r["ms"]) for r in rows(ph, ".jobs") if r["job"] == job]
        row(f"{name}: model's {what}, median / p95", p(times), ph, f"{len(times)} done")
    spaces = [r for r in rows(ph) if r.get("space") not in (None, "", "[NULL]")]
    n = {
        k: sum(r["space"] == k for r in spaces)
        for k in ("ready", "waited", "late", "skipped", "none")
    }
    model = n["ready"] + n["waited"]
    row(
        f"{name}: spaces the model's ranking decided",
        f"{model} of {len(spaces)}"
        + (f" ({100 * model / len(spaces):.0f} %)" if spaces else ""),
        ph,
        f"ranking ready {n['ready']}, waited for {n['waited']}; the decoder's rule: ranking late "
        f"{n['late']}, not waited for {n['skipped']}, none asked {n['none']}",
    )
    row(
        f"{name}: a space's wait for the ranking, median / p95",
        p([float(r["space_ms"]) for r in spaces if r["space"] in ("waited", "late")]),
        ph,
        f"the {n['waited'] + n['late']} spaces that waited",
    )
# 中文's model (#264): its "SebType zh rank", "zh next", "zh fixes" and "zh fix" sections, each job's own time. A key's
# Rime list shows before it; a job superseded by the next key ends early and isn't counted apart.
for job, what in (
    ("zh rank", "order and candidates for the letters typed"),
    ("zh next", "next words"),
    ("zh fixes", "typo corrections looked up (#478), on the keyboard's thread"),
    ("zh fix", "weighing of the corrections"),
):
    times = [float(r["ms"]) for r in rows("zh", ".jobs") if r["job"] == job]
    row(
        f"中: model's {what}, median / p95",
        p(times),
        "zh",
        f"{len(times)} done; budget 20 ms p95 (#264)",
    )
# A 中 space typed while the model's list for its letters is pending waits for it, up to 100 ms (#639): the same
# "SebType space" section as English's.
spaces = rows("zh-fast", ".spaces")
n = {
    k: sum(r["outcome"] == k for r in spaces)
    for k in ("ready", "waited", "late", "skipped")
}
row(
    "中 fast: a space's wait for the model's list, median / p95",
    p([float(r["ms"]) for r in spaces if r["outcome"] in ("waited", "late")]),
    "zh-fast",
    f"60 ms per key, a space 15 ms after its last letter; the {n['waited'] + n['late']} spaces that waited: the list came {n['waited']}, "
    f"not within 100 ms {n['late']}; of {len(spaces)} that found the list kept, it had come {n['ready']}, "
    f"wasn't expected in time {n['skipped']}",
)
for name, d, ph, note in (
    ("Fast typing", fast, "fast", "100 ms per key"),
    ("Long field", long_, "long", "20,000 characters, 100 ms per key"),
):
    jank, frames = sum(column(ph, "app_jank")), sum(column(ph, "frames"))
    row(
        f"{name}: janky frames keyboard / field (gfxinfo)",
        f"{d.get('ime_janky_pct', '–')}% / {d.get('field_janky_pct', '–')}%",
        ph,
        f"{note}; p95 frame {d.get('ime_p95_ms', '–')} / {d.get('field_p95_ms', '–')} ms",
    )
    row(
        f"{name}: frames late because of the app (frame timeline)",
        f"{jank:.0f} of {frames:.0f}",
        ph,
    )
    row(
        f"{name}: key → text on screen, median / p95",
        p(column(ph, "text_ms")),
        ph,
        f"{d.get('typed', '–')} of {d.get('taps', '–')} characters arrived within 5 s",
    )

phases = (("EN", en), ("中", zh), ("日", ja), ("fast", fast), ("long", long_))
row(
    "Keyboard crashes while typing",
    ", ".join(f"{name} {d.get('crashes', '–')}" for name, d in phases),
    None,
    "keyboard process restarts during each typing trace",
)

# perf.sh --compare-device measures an APK already installed, so it lists no entries
if (work / "apk-top.txt").exists():
    print("\nBiggest APK entries (compressed):\n")
    for line in read(work / "apk-top.txt").splitlines():
        print(f"- {line.strip()}")
