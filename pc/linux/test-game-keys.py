#!/usr/bin/env python3
"""test-game-keys.sh's checks, inside its nested KWin: a browser over D-Bus in 中文, then sdl-game.py on a rootful
Xwayland, through XIM, typed into with xdotool. Results: <out>/results.txt; exit 1 if a check fails. SebType's own, Apache-2.0."""

import os
import select
import subprocess
import sys
import time

from gi.repository import Gio, GLib

out, game_py = sys.argv[1:]
FCITX, IC = "org.fcitx.Fcitx5", "org.fcitx.Fcitx.InputContext1"
bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def result(name, ok, why):
    line = f"{'PASS' if ok else 'FAIL'} {name}: {why}"
    print(line, flush=True)
    with open(f"{out}/results.txt", "a") as f:
        f.write(line + "\n")
    return ok


def wait(cond, secs):
    end = time.time() + secs
    while True:
        if cond():
            return True
        if time.time() >= end:
            return False
        GLib.MainContext.default().iteration(False)
        time.sleep(0.01)


def call(path, iface, method, sig=None, *args):
    return bus.call_sync(
        FCITX,
        path,
        iface,
        method,
        GLib.Variant(sig, args) if sig else None,
        None,
        Gio.DBusCallFlags.NO_AUTO_START,
        10000,
        None,
    ).unpack()


def lang():
    return call("/sebtype", "org.sebtype.Core1", "State")[0]


def up():
    try:
        lang()
        return True
    except GLib.Error:
        return False


if not wait(up, 20):
    sys.exit(not result("fcitx5-up", False, "SebType never came on the bus"))

# The browser: 中文, Rime deployed.
browser, _ = call(
    "/org/freedesktop/portal/inputmethod",
    "org.fcitx.Fcitx.InputMethod1",
    "CreateInputContext",
    "(a(ss))",
    [("program", "firefox")],
)
call(browser, IC, "SetCapability", "(t)", 1 << 1 | 1 << 4 | 1 << 39)
call(browser, IC, "FocusIn")


def key(sym, code, state=0, release=False):
    call(browser, IC, "ProcessKeyEvent", "(uuubu)", sym, code, state, release, 0)


key(0xFFEB, 133)
key(0x20, 65, 0x40)
key(0x20, 65, 0x40, True)
key(0xFFEB, 133, 0x40, True)


def rime_ready():  # Rime deploys on first use; the tray icon is zh-wait until it's done (#275)
    return call("/sebtype", "org.sebtype.Core1", "State")[3] == "sebtype-zh"


if not (lang() == "zh" and wait(rime_ready, 150)):
    sys.exit(
        not result(
            "browser-in-chinese",
            False,
            f"the browser is in {lang()!r}, the icon "
            f"{call('/sebtype', 'org.sebtype.Core1', 'State')[3]!r}",
        )
    )

# The game, on X11, typing through Fcitx5's XIM as SDL3 does there. The browser lets focus go as a window
# does: its context and the game's share no focus group.
call(browser, IC, "FocusOut")
env = {**os.environ, "SDL_VIDEODRIVER": "x11", "XMODIFIERS": "@im=fcitx"}
with open(f"{out}/sdl-game.log", "w") as log:
    game = subprocess.Popen(
        [sys.executable, game_py, "60"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=log,
        text=True,
        env=env,
    )
lines, rest = [], [b""]


def read(secs):  # the game's lines that come within secs
    end = time.time() + secs
    while time.time() < end:
        # The pipe itself, not its buffered reader: select can't see lines already in that buffer.
        if select.select([game.stdout], [], [], 0.05)[0]:
            chunk = os.read(game.stdout.fileno(), 4096)
            if not chunk:
                break
            *done, rest[0] = (rest[0] + chunk).split(b"\n")
            lines.extend(line.decode().strip() for line in done)
        GLib.MainContext.default().iteration(False)


def xdotool(*args):
    return subprocess.run(
        ["xdotool", *args], capture_output=True, text=True, timeout=20, check=False
    ).stdout


read(
    5
)  # with no window manager the game takes the focus as it shows; xdotool may not find SDL3's window by name
if win := xdotool("search", "--name", "SebType game").split():
    xdotool("windowfocus", win[0])
read(3)
if "ready" not in lines:
    sys.exit(
        not result(
            "game-has-focus", False, f"the game never got the keyboard focus: {lines}"
        )
    )


def typed(*keys):
    del lines[:]
    for k in keys:
        xdotool("key", "--delay", "100", k)
    read(2)
    return [line for line in lines if line.startswith(("text", "editing"))]


def contexts():  # Fcitx5's input contexts, their programs and focus, for a failure's line
    info = call("/controller", "org.fcitx.Fcitx.Controller1", "DebugInfo")[0]
    return " | ".join(line.strip() for line in info.splitlines() if line.strip())


got, want = typed(*"wasdhgf"), [f"text {c}" for c in "wasdhgf"]
ok = result(
    "game-keys-reach-the-game",
    got == want,
    "W A S D H G F as typed, no preedit"
    if got == want
    else f"{got}, the game in {lang()!r}; {contexts()}",
)
was = lang()
typed("super+space")
switched = lang()
got = typed("w", "a")
# SebType takes them into 中文's pinyin, which the game may not show (SDL's XIM leaves it to Fcitx5's panel).
ok &= result(
    "game-keys-reach-sebtype",
    switched == "zh" and not any(line.startswith("text") for line in got),
    f"the game was in {was!r}, Win+Space there {switched!r}, then w a gave {got}",
)
typed("super+space")  # the game left in English, so the browser's 中文 below is its own
game.stdin.close()
game.wait(10)
call(browser, IC, "FocusIn")
wait(lambda: False, 0.2)
ok &= result(
    "browser-keeps-chinese",
    lang() == "zh",
    f"the browser is in {lang()!r} after the game",
)
sys.exit(0 if ok else 1)
