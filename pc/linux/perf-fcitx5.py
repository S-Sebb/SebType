# One run of a private Fcitx5 for perf.sh's comparison with the reference keyboards (#655, #659):
#   python3 perf-fcitx5.py <out> sebtype|reference <run> <中文 inputs file> <日本語 inputs file>
# inside a private D-Bus session with a sandbox HOME (perf.sh), with SebType's build or with Fcitx5's Pinyin
# and fcitx5-mozc. Starts Fcitx5 twice: the first start (Rime deploys SebType's data) for its peak, then a
# second start that types each input followed by a space, 中文 first, then 日本語.
# Memory is Fcitx5's with the sandbox's mozc_server (fcitx5-mozc runs Mozc there; SebType runs it in
# Fcitx5): RSS at the second start, after 中文 and after 日本語, and the first start's peak (the sum of each
# process's peak). A key's time is from its press until the panel's last update (UpdateClientSideUI) with
# none for QUIET_S after it: what the box shows for the key, SebType's model's list included. QUIET_S stays
# under the 300 ms pause after which SebType's correction comes (core/src/chinese.cpp's kFixPause): that is a
# second step, not the key's. A list later than QUIET_S would count on the next key.
# CPU time is Fcitx5's own (user and system) while each language is typed: SebType's model works on threads in it.
# Prints key=value lines, kB, microseconds and ms; the RSS after 中文 also by kind of mapping (smaps) for SebType.
# Saves each smaps in <out>.
import os
import shutil
import sys
import time

import dbus
from gi.repository import GLib
from private_fcitx import SYMS, Fcitx

out, which, run, zh_file, ja_file = sys.argv[1:6]
zh, ja = (open(f).read().split() for f in (zh_file, ja_file))
reference = which == "reference"
QUIET_S = 0.25
# Preedit, formatted preedit and the panel drawn by the app: Fcitx5 sends the candidates over D-Bus.
CAPABILITY = (1 << 1) | (1 << 4) | (1 << 39)


def procs():
    """The sandbox's Fcitx5 and mozc_server."""
    home = f"HOME={os.environ['HOME']}".encode()
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            comm = open(f"/proc/{pid}/comm").read().strip()
            env = open(f"/proc/{pid}/environ", "rb").read().split(b"\0")
        except OSError:  # gone, or another user's
            continue
        if comm in ("fcitx5", "mozc_server") and home in env:
            yield pid


def memory():
    """Their summed resident memory now and at each one's peak, in kB."""
    rss = hwm = 0
    for pid in procs():
        fields = dict(line.split(":", 1) for line in open(f"/proc/{pid}/status"))
        rss += int(fields["VmRSS"].split()[0])
        hwm += int(fields["VmHWM"].split()[0])
    return rss, hwm


def kinds(fcitx):
    """Fcitx5's resident kB per kind of mapping."""
    sums, name = {}, ""
    for line in open(f"/proc/{fcitx.p.pid}/smaps"):
        head = line.split()
        # A mapping's first line: range perms offset dev inode [path]
        if not head[0].endswith(":"):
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


def timed(fcitx, keys):
    """Types KEYS; each key's time in microseconds."""
    last = [0.0]
    match = fcitx.ic.connect_to_signal(
        "UpdateClientSideUI", lambda *_: last.__setitem__(0, time.monotonic())
    )
    context, times = GLib.MainContext.default(), []
    for ch in keys:
        sym = dbus.UInt32(SYMS.get(ch, ord(ch)))
        start = last[0] = time.monotonic()
        fcitx.ic.ProcessKeyEvent(
            sym, dbus.UInt32(0), dbus.UInt32(0), False, dbus.UInt32(0)
        )
        done = time.monotonic()
        while time.monotonic() - max(done, last[0]) < QUIET_S:
            context.iteration(False) or time.sleep(0.001)
        times.append(int((max(done, last[0]) - start) * 1e6))
        fcitx.ic.ProcessKeyEvent(
            sym, dbus.UInt32(0), dbus.UInt32(0), True, dbus.UInt32(0)
        )
    match.remove()
    return times


def cpu_ms(fcitx):
    fields = open(f"/proc/{fcitx.p.pid}/stat").read().rsplit(")", 1)[1].split()
    return (
        (int(fields[11]) + int(fields[12])) * 1000 // os.sysconf("SC_CLK_TCK")
    )  # utime, stime


def typing(lang, inputs, fcitx):
    if not fcitx.language(lang):
        sys.exit(f"{lang} didn't take keys")
    cpu = cpu_ms(fcitx)
    times = timed(fcitx, "".join(i + " " for i in inputs))
    print(
        f"{lang}_rss_kb={memory()[0]}\n{lang}_keys_us={','.join(map(str, times))}\n{lang}_cpu_ms={cpu_ms(fcitx) - cpu}",
        flush=True,
    )
    # Not shutil.copy: it would give the copy /proc's read-only mode, and the next run couldn't overwrite it.
    shutil.copyfile(
        f"/proc/{fcitx.p.pid}/smaps",
        f"{out}/pc-perf-fcitx5-{which}-{run}-smaps-{lang}.txt",
    )


log = f"{out}/pc-perf-fcitx5-{which}-{run}"
first = Fcitx(f"{log}-first.log", reference, CAPABILITY)
if not first.language("zh"):
    sys.exit("zh didn't take keys at the first start")
timed(first, "".join(i + " " for i in zh[:3]))
print(f"first_hwm_kb={memory()[1]}", flush=True)
first.stop()
f = Fcitx(f"{log}.log", reference, CAPABILITY)
print(f"start_rss_kb={memory()[0]}", flush=True)
typing("zh", zh, f)
if not reference:
    for kind, kb in sorted(kinds(f).items()):
        print(f"zh_{kind}_kb={kb}")
typing("ja", ja, f)
f.stop()
