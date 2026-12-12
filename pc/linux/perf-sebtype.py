# One run of a private standalone sebtype-im for perf.sh (#655, #659, #789):
#   python3 perf-sebtype.py <out> sebtype|sebtype-pinyin <run> <中文 inputs file> <日本語 inputs file>
# inside a private D-Bus session with a sandbox HOME (perf.sh).
# Starts sebtype-im twice: the first start for its peak RSS, then a second start that types each input
# followed by a space, 中文 first, then 日本語.
# Prints key=value lines (kB, microseconds, ms) and saves smaps in <out>.
import os
import shutil
import sys
import time

import dbus
from gi.repository import GLib
from private_sebtype import IBUS_RELEASE_MASK, SYMS, SebTypeDaemon

out, which, run, zh_file, ja_file = sys.argv[1:6]
zh, ja = (open(f).read().split() for f in (zh_file, ja_file))
QUIET_S = 0.25


def memory(pid):
    fields = dict(line.split(":", 1) for line in open(f"/proc/{pid}/status"))
    return int(fields["VmRSS"].split()[0]), int(fields["VmHWM"].split()[0])


def kinds(pid):
    """sebtype-im's resident kB per kind of mapping."""
    sums, name = {}, ""
    for line in open(f"/proc/{pid}/smaps"):
        head = line.split()
        if not head[0].endswith(":"):
            name = head[5] if len(head) > 5 else ""
        elif head[0] == "Rss:":
            if "/sebtype/" in name and name.endswith((".dict", ".sblm")):
                kind = "dict_files"
            elif name.startswith("/"):
                kind = "other_files"
            else:
                kind = "anon"
            sums[kind] = sums.get(kind, 0) + int(head[1])
    return sums


def timed(daemon, keys):
    """Types KEYS; each key's time in microseconds until the last lookup/preedit update settles."""
    last = [0.0]
    matches = [
        daemon.ic.connect_to_signal(
            sig, lambda *_: last.__setitem__(0, time.monotonic())
        )
        for sig in ("UpdateLookupTable", "UpdatePreeditText", "CommitText")
    ]
    context, times = GLib.MainContext.default(), []
    for ch in keys:
        sym = dbus.UInt32(SYMS.get(ch, ord(ch)))
        start = last[0] = time.monotonic()
        daemon.ic.ProcessKeyEvent(sym, dbus.UInt32(0), dbus.UInt32(0))
        done = time.monotonic()
        while time.monotonic() - max(done, last[0]) < QUIET_S:
            context.iteration(False) or time.sleep(0.001)
        times.append(int((max(done, last[0]) - start) * 1e6))
        daemon.ic.ProcessKeyEvent(sym, dbus.UInt32(0), dbus.UInt32(IBUS_RELEASE_MASK))
    for m in matches:
        m.remove()
    return times


def cpu_ms(pid):
    fields = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) * 1000 // os.sysconf("SC_CLK_TCK")


def typing(lang, inputs, daemon):
    if not daemon.language(lang):
        sys.exit(f"{lang} didn't take keys")
    cpu = cpu_ms(daemon.p.pid)
    times = timed(daemon, "".join(i + " " for i in inputs))
    print(
        f"{lang}_rss_kb={memory(daemon.p.pid)[0]}\n"
        f"{lang}_keys_us={','.join(map(str, times))}\n"
        f"{lang}_cpu_ms={cpu_ms(daemon.p.pid) - cpu}",
        flush=True,
    )
    shutil.copyfile(
        f"/proc/{daemon.p.pid}/smaps",
        f"{out}/pc-perf-sebtype-{which}-{run}-smaps-{lang}.txt",
    )


log = f"{out}/pc-perf-sebtype-{which}-{run}"
first = SebTypeDaemon(f"{log}-first.log")
if not first.language("zh"):
    sys.exit("zh didn't take keys at the first start")
timed(first, "".join(i + " " for i in zh[:3]))
print(f"first_hwm_kb={memory(first.p.pid)[1]}", flush=True)
first.stop()

d = SebTypeDaemon(f"{log}.log")
print(f"start_rss_kb={memory(d.p.pid)[0]}", flush=True)
typing("zh", zh, d)
for kind, kb in sorted(kinds(d.p.pid).items()):
    print(f"zh_{kind}_kb={kb}")
typing("ja", ja, d)
d.stop()
