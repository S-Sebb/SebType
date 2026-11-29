# Memory of a private Fcitx5 running SebType's build under test (#655), for perf.sh's fcitx5-memory row:
#   python3 perf-fcitx5.py <out> <中文 inputs file> <日本語 inputs file>
# inside a private D-Bus session with a sandbox HOME whose Rime folder is SebType's Chinese data (perf.sh).
# Starts Fcitx5 twice: the first start deploys Rime (its peak), the second is what every later start costs.
# Types each input followed by a space, 中文 first, then 日本語. Prints key=value lines: rss_kb and hwm_kb at
# each moment, and after 中文 the resident memory by kind (smaps): Rime's mapped tables, other files (libraries)
# and anonymous memory (the heap, the model's weights, read rather than mapped, and llama.cpp's buffers).
# Saves the smaps after each typing set in <out>.
import shutil
import sys

from private_fcitx import Fcitx

out, zh_file, ja_file = sys.argv[1:4]
zh, ja = (open(f).read().split() for f in (zh_file, ja_file))


def status(fcitx):
    """Its resident memory now and at its peak, in kB."""
    fields = dict(line.split(":", 1) for line in open(f"/proc/{fcitx.p.pid}/status"))
    return (int(fields[k].split()[0]) for k in ("VmRSS", "VmHWM"))


def kinds(pid):
    """Resident kB per kind of mapping."""
    sums, name = {}, ""
    for line in open(f"/proc/{pid}/smaps"):
        head = line.split()
        if not head[0].endswith(
            ":"
        ):  # a mapping's first line: range perms offset dev inode [path]
            name = head[5] if len(head) > 5 else ""
        elif head[0] == "Rss:":
            if "/rime/" in name or name.endswith((".bin", ".gram")):
                kind = "rime_files"
            elif name.startswith("/"):
                kind = "other_files"
            else:  # [heap], [stack], anonymous
                kind = "anon"
            sums[kind] = sums.get(kind, 0) + int(head[1])
    return sums


def run(name, lang, inputs, fcitx):
    if not fcitx.language(lang):
        sys.exit(f"{lang} didn't take keys")
    for keys in inputs:
        fcitx.type(keys + " ")
    rss, hwm = status(fcitx)
    print(f"{name}_rss_kb={rss}\n{name}_hwm_kb={hwm}", flush=True)
    smaps = f"{out}/pc-perf-fcitx5-smaps-{name}.txt"
    shutil.copy(f"/proc/{fcitx.p.pid}/smaps", smaps)


# The first start: Rime deploys SebType's data and its schemas.
first = Fcitx(f"{out}/pc-perf-fcitx5-first.log")
run("first_zh", "zh", zh[:3], first)
first.stop()
f = Fcitx(f"{out}/pc-perf-fcitx5.log")
rss, hwm = status(f)
print(f"start_rss_kb={rss}", flush=True)
run("zh", "zh", zh, f)
for kind, kb in sorted(kinds(f.p.pid).items()):
    print(f"zh_{kind}_kb={kb}")
run("ja", "ja", ja, f)
f.stop()
