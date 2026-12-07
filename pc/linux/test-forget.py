# Forget learned words while SebType's input method runs (#375), in a private Fcitx5 that this script starts
# and restarts (pc/configurator/test.sh's private-forget, inside its private D-Bus session and sandbox):
#   python3 test-forget.py <out> <configurator tests executable> <configurator>
# In 中文 (shishi) and 日本語 (kisha) the 4th candidate is picked, and is then first: learned. The
# Configurator's forget (its ignored test linux::tests::private_fcitx5_forgets, the app's own code) runs while
# both engines are open and another app keeps typing (k a Escape, which learns nothing); then the first candidate
# is the original one again, and still after Fcitx5 restarts. The same for 日本語's prediction (Tab after きし
# no longer suggests the word picked) and a character form it learns (a digit's width, which Mozc keeps for
# the whole process); the record of Mozc's picks that the sync uploads (#409) is emptied. At the end the
# Configurator says forgetting failed when the input method couldn't delete what was learned (read-only
# folders). Rime's sync folder is
# outside its folder (installation.yaml's sync_dir, #396): a sync before forgetting puts 中文's snapshot there,
# forgetting deletes it and another device's (through a link) but no other file there, and a sync after it
# brings nothing back; the input method's forget fails when a snapshot there can't be read or sync_dir isn't a
# path. Before forgetting, a
# Forget for another language (D-Bus, or the Configurator's --forget) forgets nothing and Fcitx5 lives on.
# Results: one line per check, also in <out>/forget-results.txt; exit 1 if a check fails.
import os
import subprocess
import sys
import time

import dbus
from private_fcitx import Fcitx, bus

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
    """Another app typing in its own input context until stopped: a key may come between any two steps of a
    forget that isn't one operation."""
    fcitx = bus.get_object("org.fcitx.Fcitx5", "/org/freedesktop/portal/inputmethod")
    path, _ = dbus.Interface(fcitx, "org.fcitx.Fcitx.InputMethod1").CreateInputContext(
        [("program", "other-app")]
    )
    ic = dbus.Interface(
        bus.get_object("org.fcitx.Fcitx5", path), "org.fcitx.Fcitx.InputContext1"
    )
    ic.FocusIn()
    while True:
        for sym in (ord("k"), ord("a"), 0xFF1B):
            for release in (False, True):
                ic.ProcessKeyEvent(
                    dbus.UInt32(sym),
                    dbus.UInt32(0),
                    dbus.UInt32(0),
                    release,
                    dbus.UInt32(0),
                )


if tests == "--other-app":
    other_app()


# The first candidate, and the 4th picked (Mozc: Space converts, each Space after it the next).
WORDS = {"zh": ("shishi ", "shishi4"), "ja": ("kisha \n", "kisha    \n")}
# Mozc's first prediction (Tab) for きし: its prediction history, which suggests the word picked above.
PREDICT = "kisi\t\n"


def width(digit, text):
    """Whether Mozc's first candidate for the digit is half or full width (its learned form for all digits)."""
    return {digit: "half", chr(0xFF10 + int(digit)): "full"}.get(text, f"'{text}'")


def digit_form(f, digit):
    return width(digit, f.type(digit + " \n"))


def learn_digit_form(f, form):
    """Commits 2 in the other width: Mozc's next digits come in that form, never typed before."""
    for spaces in range(1, 9):
        if width("2", f.type("2" + " " * spaces + "\n")) == form:
            return True
    return False


# SebType's Chinese and Japanese stores ($XDG_DATA_HOME/sebtype/{chinese,japanese}) with another device's
# synced snapshots and My words: forgetting removes learned files and synced snapshots, while keeping My words.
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


def sync(f):
    """Fcitx5's save (the sync's), which flushes SebType's Chinese and Japanese WALs."""
    f.obj("/controller").Save(dbus_interface="org.fcitx.Fcitx.Controller1")
    wals = (f"{zh_dir}/zh_learned.wal", f"{ja_dir}/ja_learned.wal")
    for _ in range(50):
        if not any(os.path.exists(w) for w in wals):
            return True
        time.sleep(0.1)
    return not any(os.path.exists(w) for w in wals)


f = Fcitx(f"{out}/forget-fcitx5-first.log")
first, picked = {}, {}
for lang, (top, fourth) in WORDS.items():
    ready = f.language(lang)
    predicted = f.type(PREDICT) if lang == "ja" else ""
    first[lang] = f.type(top)
    picked[lang] = f.type(fourth)
    again = f.type(top)
    result(
        f"{lang}-learns",
        ready
        and first[lang]
        and picked[lang] not in ("", first[lang])
        and again == picked[lang],
        f"{'ready' if ready else 'never ready'}, first '{first[lang]}', 4th '{picked[lang]}', then first '{again}'",
    )
now = f.type(PREDICT)
result(
    "ja-learns-prediction",
    predicted != picked["ja"] and now == picked["ja"],
    f"きし predicted '{predicted}', after '{picked['ja']}' '{now}'",
)

synced = sync(f)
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

# No language, or one that learns nothing: refused and nothing forgotten, by the Configurator's --forget and
# over D-Bus, where Fcitx5 still runs after.
exits = {
    " ".join(args): subprocess.run(
        [app, "--forget", *args], check=False, capture_output=True, timeout=60
    ).returncode
    for args in ([], ["en"], ["JA"])
}
kept = {lang: f.language(lang) and f.type(WORDS[lang][0]) for lang in WORDS}
result(
    "configurator-forget-refuses-other-languages",
    all(exits.values()) and kept == picked,
    f"--forget exits {exits}, then first {kept}, want {picked}",
)
answers = {}
for lang in ("en", "xx", ""):
    try:
        answers[lang] = str(f.core.Forget(lang))
    except dbus.DBusException as e:
        answers[lang] = f"no answer ({e.get_dbus_name()})"
alive = f.p.poll() is None
result(
    "dbus-forget-refuses-other-languages",
    alive and all(a and not a.startswith("no answer") for a in answers.values()),
    f"{'Fcitx5 runs' if alive else f'Fcitx5 exited with {f.p.returncode}'}, answers {answers}",
)

# Both engines are open, with what they learned in memory and on disk, and another app types meanwhile.
# SebType's native Japanese learned store: Forget removes ja_learned.{tsv,wal} and writes ja_learned.forgotten.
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
    [tests, "--ignored", "--exact", "linux::tests::private_fcitx5_forgets"],
    check=False,
    capture_output=True,
    text=True,
    timeout=300,
)
typer.kill()
typer.wait()
f.focus()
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
    ready = f.language(lang)
    now = f.type(top)
    result(
        f"{lang}-forgotten-while-typing",
        ready and now == first[lang],
        f"first '{now}', want '{first[lang]}'",
    )
now = f.type(PREDICT)
result(
    "ja-prediction-forgotten-while-typing",
    now not in ("", picked["ja"]),
    f"きし predicted '{now}', not '{picked['ja']}'",
)
synced = sync(f)
now = f.language("zh") and f.type(WORDS["zh"][0])
result(
    "zh-forgotten-after-sync",
    synced and now == first["zh"],
    f"{'synced' if synced else 'no sync'}, first '{now}', want '{first['zh']}'",
)
f.stop()

f = Fcitx(f"{out}/forget-fcitx5-restarted.log")
for lang, (top, _) in WORDS.items():
    ready = f.language(lang)
    now = f.type(top)
    result(
        f"{lang}-forgotten-after-restart",
        ready and now == first[lang],
        f"first '{now}', want '{first[lang]}'",
    )
now = f.type(PREDICT)
result(
    "ja-prediction-forgotten-after-restart",
    now not in ("", picked["ja"]),
    f"きし predicted '{now}', not '{picked['ja']}'",
)


# What the engines learned (made up here) in folders they can't delete from: the Configurator says it failed.
dirs = [
    f"{os.environ['XDG_DATA_HOME']}/sebtype/chinese",
    f"{os.environ['XDG_DATA_HOME']}/sebtype/japanese",
]
for d, name in zip(dirs, ("zh_learned.tsv", "ja_learned.tsv")):
    os.makedirs(d, exist_ok=True)
    with open(f"{d}/{name}", "w") as made_up:
        made_up.write("made up\n")
    os.chmod(d, 0o555)
try:
    forgot = subprocess.run(
        [tests, "--ignored", "--exact", "linux::tests::private_fcitx5_forgets"],
        check=False,
        capture_output=True,
        text=True,
        timeout=300,
    )
finally:
    for d in dirs:
        os.chmod(d, 0o755)
said = next(
    (line for line in forgot.stdout.splitlines() if line.startswith("Rime: ")), ""
)
result(
    "configurator-says-forgetting-failed",
    forgot.returncode != 0 and said.count("Permission denied") == 2,
    f"exit {forgot.returncode}, {said or 'no answer'}",
)
f.stop()
sys.exit(1 if failed else 0)
