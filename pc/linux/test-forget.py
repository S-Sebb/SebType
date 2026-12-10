# Forget learned words while standalone sebtype-im runs (#375, #789), in a private sebtype-im that this script
# starts and restarts (pc/configurator/test.sh's private-forget, inside its private D-Bus session and sandbox):
#   python3 test-forget.py <out> <configurator tests executable> <configurator>
# Results: one line per check, also in <out>/forget-results.txt; exit 1 if a check fails.
import os
import subprocess
import sys
import time

import dbus
from private_sebtype import IBUS_RELEASE_MASK, SebTypeDaemon, bus

out, tests = sys.argv[1:3]
app = sys.argv[3] if len(sys.argv) > 3 else ""
failed = 0


def result(name, ok, why):
    global failed
    failed += not ok
    line = f"{'PASS' if ok else 'FAIL'} {name}: {why}"
    print(line, flush=True)
    with open(f"{out}/forget-results.txt", "a") as f:
        f.write(line + "\n")


def other_app():
    """Another app typing in its own IBus input context until stopped."""
    portal = dbus.Interface(
        bus.get_object("org.freedesktop.portal.IBus", "/org/freedesktop/IBus"),
        "org.freedesktop.IBus.Portal",
    )
    path = str(portal.CreateInputContext("other-app"))
    ic = dbus.Interface(
        bus.get_object("org.freedesktop.portal.IBus", path),
        "org.freedesktop.IBus.InputContext",
    )
    ic.FocusIn()
    while True:
        for sym in (ord("k"), ord("a"), 0xFF1B):
            ic.ProcessKeyEvent(dbus.UInt32(sym), dbus.UInt32(0), dbus.UInt32(0))
            ic.ProcessKeyEvent(
                dbus.UInt32(sym), dbus.UInt32(0), dbus.UInt32(IBUS_RELEASE_MASK)
            )


if tests == "--other-app":
    other_app()


WORDS = {"zh": ("shishi ", "shishi4"), "ja": ("kisha \n", "kisha    \n")}
PREDICT = "kisi\t\n"

zh_dir = f"{os.environ['XDG_DATA_HOME']}/sebtype/chinese"
ja_dir = f"{os.environ['XDG_DATA_HOME']}/sebtype/japanese"
SNAPSHOT = "# Rime user dictionary\n#@/db_name\trime_ice\n"
phone_snap = f"{zh_dir}/sync/phone/rime_ice.userdb.txt"
my_words = f"{zh_dir}/zh_my_words.tsv"
synced_my_words = f"{zh_dir}/sync/phone/zh_my_words.userdb.txt"
ja_my_words = f"{ja_dir}/ja_my_words.tsv"
os.makedirs(os.path.dirname(phone_snap), exist_ok=True)
os.makedirs(ja_dir, exist_ok=True)
with open(phone_snap, "w", encoding="utf-8") as s:
    s.write(SNAPSHOT)
with open(my_words, "w", encoding="utf-8") as s:
    s.write("测词\tceci\n")
with open(synced_my_words, "w", encoding="utf-8") as s:
    s.write("ceci\t测词\t名詞\t\t1000\n")
with open(ja_my_words, "w", encoding="utf-8") as s:
    s.write("せぶ\tSebType\t1\n")


def sync(d):
    """sebtype-im's Save, which flushes Chinese and Japanese WALs."""
    d.core.Save()
    wals = (f"{zh_dir}/zh_learned.wal", f"{ja_dir}/ja_learned.wal")
    for _ in range(80):
        if not any(os.path.exists(w) for w in wals):
            return True
        time.sleep(0.1)
    return not any(os.path.exists(w) for w in wals)


d = SebTypeDaemon(f"{out}/forget-sebtype-first.log")
first, picked = {}, {}
for lang, (top, fourth) in WORDS.items():
    ready = d.language(lang)
    predicted = d.type(PREDICT) if lang == "ja" else ""
    first[lang] = d.type(top)
    picked[lang] = d.type(fourth)
    again = d.type(top)
    result(
        f"{lang}-learns",
        ready
        and first[lang]
        and picked[lang] not in ("", first[lang])
        and again == picked[lang],
        f"{'ready' if ready else 'never ready'}, first '{first[lang]}', 4th '{picked[lang]}', then first '{again}'",
    )
now = d.type(PREDICT)
result(
    "ja-learns-prediction",
    predicted != picked["ja"] and now == picked["ja"],
    f"きし predicted '{predicted}', after '{picked['ja']}' '{now}'",
)

synced = sync(d)
result(
    "zh-flushes-learned-tsv",
    synced and os.path.exists(f"{zh_dir}/zh_learned.tsv"),
    f"zh_learned.tsv {'present' if os.path.exists(f'{zh_dir}/zh_learned.tsv') else 'missing'} in {zh_dir}",
)
result(
    "ja-flushes-learned-tsv",
    synced and os.path.exists(f"{ja_dir}/ja_learned.tsv"),
    f"ja_learned.tsv {'present' if os.path.exists(f'{ja_dir}/ja_learned.tsv') else 'missing'} in {ja_dir}",
)

exits = {
    " ".join(args): subprocess.run(
        [app, "--forget", *args], check=False, capture_output=True, timeout=60
    ).returncode
    for args in ([], ["en"], ["JA"])
}
kept = {lang: d.language(lang) and d.type(WORDS[lang][0]) for lang in WORDS}
result(
    "configurator-forget-refuses-other-languages",
    all(exits.values()) and kept == picked,
    f"--forget exits {exits}, then first {kept}, want {picked}",
)
answers = {}
for lang in ("en", "xx", ""):
    try:
        answers[lang] = str(d.core.Forget(lang))
    except dbus.DBusException as e:
        answers[lang] = f"no answer ({e.get_dbus_name()})"
alive = d.p.poll() is None
result(
    "dbus-forget-refuses-other-languages",
    alive and all(a and not a.startswith("no answer") for a in answers.values()),
    f"{'sebtype-im runs' if alive else f'sebtype-im exited with {d.p.returncode}'}, answers {answers}",
)

own = f"{ja_dir}/ja_learned.tsv"


def record():
    out_text = ""
    for p in (own, f"{ja_dir}/ja_learned.wal"):
        try:
            with open(p, encoding="utf-8") as r:
                out_text += r.read()
        except FileNotFoundError:
            pass
    return out_text


recorded = f"\t{picked['ja']}\t" in record()
typer = subprocess.Popen([sys.executable, __file__, out, "--other-app"])
time.sleep(1)
forgot = subprocess.run(
    [tests, "--ignored", "--exact", "linux::tests::private_sebtype_forgets"],
    check=False,
    capture_output=True,
    text=True,
    timeout=300,
)
typer.kill()
typer.wait()
d.focus()
with open(f"{out}/forget-configurator.log", "w") as log:
    log.write(forgot.stdout + forgot.stderr)
result(
    "configurator-forgets",
    forgot.returncode == 0,
    f"exit {forgot.returncode}, see {out}/forget-configurator.log",
)

result(
    "ja-record-forgotten",
    recorded
    and not os.path.exists(own)
    and not os.path.exists(f"{ja_dir}/ja_learned.wal")
    and os.path.exists(f"{ja_dir}/ja_learned.forgotten")
    and os.path.exists(ja_my_words),
    f"'{picked['ja']}' {'in' if recorded else 'not in'} the record before, after {record()!r}",
)
result(
    "zh-snapshots-forgotten-and-my-words-kept",
    not os.path.exists(phone_snap)
    and os.path.exists(my_words)
    and os.path.exists(synced_my_words),
    f"phone_snap exists={os.path.exists(phone_snap)}, my_words exists={os.path.exists(my_words)}",
)
for lang, (top, _) in WORDS.items():
    ready = d.language(lang)
    now = d.type(top)
    result(
        f"{lang}-forgotten-while-typing",
        ready and now == first[lang],
        f"first '{now}', want '{first[lang]}'",
    )
now = d.type(PREDICT)
result(
    "ja-prediction-forgotten-while-typing",
    now not in ("", picked["ja"]),
    f"きし predicted '{now}', not '{picked['ja']}'",
)
synced = sync(d)
now = d.language("zh") and d.type(WORDS["zh"][0])
result(
    "zh-forgotten-after-sync",
    synced and now == first["zh"],
    f"{'synced' if synced else 'no sync'}, first '{now}', want '{first['zh']}'",
)
d.stop()

d = SebTypeDaemon(f"{out}/forget-sebtype-restarted.log")
for lang, (top, _) in WORDS.items():
    ready = d.language(lang)
    now = d.type(top)
    result(
        f"{lang}-forgotten-after-restart",
        ready and now == first[lang],
        f"first '{now}', want '{first[lang]}'",
    )
now = d.type(PREDICT)
result(
    "ja-prediction-forgotten-after-restart",
    now not in ("", picked["ja"]),
    f"きし predicted '{now}', not '{picked['ja']}'",
)

dirs = [
    f"{os.environ['XDG_DATA_HOME']}/sebtype/chinese",
    f"{os.environ['XDG_DATA_HOME']}/sebtype/japanese",
]
for folder, name in zip(dirs, ("zh_learned.tsv", "ja_learned.tsv")):
    os.makedirs(folder, exist_ok=True)
    with open(f"{folder}/{name}", "w") as made_up:
        made_up.write("made up\n")
    os.chmod(folder, 0o555)
try:
    forgot = subprocess.run(
        [tests, "--ignored", "--exact", "linux::tests::private_sebtype_forgets"],
        check=False,
        capture_output=True,
        text=True,
        timeout=300,
    )
finally:
    for folder in dirs:
        os.chmod(folder, 0o755)
said = next(
    (line for line in forgot.stdout.splitlines() if line.startswith("Rime: ")), ""
)
result(
    "configurator-says-forgetting-failed",
    forgot.returncode != 0 and said.count("Permission denied") == 2,
    f"exit {forgot.returncode}, {said or 'no answer'}",
)
d.stop()
sys.exit(1 if failed else 0)
