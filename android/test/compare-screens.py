#!/usr/bin/env python3
"""Screenshots of the FUTO-based keyboard (its last release, TODAY_APK) next to SebType's own (#191) on the emulator, for the
user to judge the look by eye: English with its suggestions and next words, caps lock, the action bar, All
Actions and its emoji, clipboard and keyboard modes panels, emoji and clipboard search, the copied text offered, symbols, a long press,
中文 with pinyin and candidates, its 简/繁 menu, and 日本語, in the system's light and dark mode. Run
under the emulator's lock:

    android/emulator.sh -- android/test/compare-screens.py TODAY_APK NEW_APK FIELD_APK OUTDIR

Installs both afresh (their data is lost), types into the perf field app (android/perf/build-field.sh)
and writes OUTDIR/<mode>-<state>-<today|new>.png, the keyboard's part of the screen at most 1000 px
across, and OUTDIR/index.html, the two side by side.
"""

import os
import re
import subprocess
import sys
import time
import xml.etree.ElementTree as ET

from PIL import Image

today_apk, new_apk, field_apk, outdir = sys.argv[1:5]
# ONLY=caps,split retakes those states alone; the page keeps the others' pictures
ONLY = set(filter(None, os.environ.get("ONLY", "").split(",")))
serial = os.environ["ANDROID_SERIAL"]
FIELD = "dev.sebb.sebtype.perffield/.PerfField"
APPS = {
    "today": (
        "dev.sebb.sebtype",
        "org.futo.inputmethod.latin.LatinIME",
        "main_keyboard_frame",
        today_apk,
    ),
    # Both are dev.sebb.sebtype, with the same service name (#262): each run installs one over the other.
    "new": (
        "dev.sebb.sebtype",
        "org.futo.inputmethod.latin.LatinIME",
        "keyboard",
        new_apk,
    ),
}
# An app given as "-" is left out: its pictures from an earlier run stay on the page
TAKEN = {app: v for app, v in APPS.items() if v[3] != "-"}
STATES = [
    ("en", "English"),
    ("en-words", "English: hel"),
    ("en-next", "English: hello and a space, next words"),
    ("caps", "Caps lock"),
    ("action-bar", "The action bar"),
    ("all-actions", "All Actions"),
    ("emoji", "Emoji"),
    ("emoji-search", "Emoji: searching smile"),
    ("clipboard", "Clipboard, with a copy"),
    ("clipboard-search", "Clipboard: searching seb"),
    ("edit-actions", "All Actions: Edit actions"),
    ("modes", "Keyboard modes"),
    ("one-handed", "One-handed mode"),
    ("split", "Split mode"),
    ("floating", "Floating mode"),
    ("resize", "Keyboard modes: Resize Keyboard"),
    ("quick-clip", "Text just copied, in the bar"),
    ("incognito", "Incognito on, nothing typed"),
    ("symbols", "Symbols"),
    ("long-press", "Long press on e"),
    ("zh", "中文: nihao"),
    ("zh-menu", "中文's menu with 简/繁"),
    ("ja-empty", "日本語, nothing typed"),
    ("ja", "日本語: nihongo"),
]


def adb(*args, timeout=120):
    return subprocess.run(
        ["adb", "-s", serial, *args], capture_output=True, text=True, timeout=timeout
    ).stdout


def nodes():
    adb("shell", "uiautomator", "dump", "--windows", "/sdcard/sebtype-ui.xml")
    xml = adb("shell", "cat", "/sdcard/sebtype-ui.xml")
    out = []
    for n in ET.fromstring(xml[xml.index("<") :]).iter("node"):
        m = re.match(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]", n.get("bounds", ""))
        if m:
            out.append(
                (
                    n.get("text") or n.get("content-desc") or "",
                    tuple(map(int, m.groups())),
                    n.get("resource-id"),
                )
            )
    return out


def frame(app):
    pkg, _, rid, _ = APPS[app]
    for _ in range(30):
        f = next((b for _, b, r in nodes() if r == f"{pkg}:id/{rid}"), None)
        if f:
            return f
        time.sleep(1)
    raise SystemExit(f"{app}: no keyboard")


def tap(x, y):
    adb("shell", "input", "tap", str(int(x)), str(int(y)))


def tap_label(*labels):
    for _ in range(10):
        b = next((b for t, b, _ in nodes() if t in labels), None)
        if b:
            tap((b[0] + b[2]) / 2, (b[1] + b[3]) / 2)
            time.sleep(1.5)
            return
        time.sleep(1)
    raise SystemExit(
        f"no {labels[0]} among {sorted({t for t, _, _ in nodes() if t})[:40]}"
    )


class Keys:
    """Places on the uniform QWERTY both keyboards share: four rows, ten keys across."""

    def __init__(self, f):
        self.l, self.t, self.r, self.b = f
        self.w = (self.r - self.l) / 10

    def row(self, r):
        return self.t + (r + 0.5) * (self.b - self.t) / 4

    def letter(self, ch):
        for r, (letters, indent) in enumerate(
            (("qwertyuiop", 0.5), ("asdfghjkl", 1), ("zxcvbnm", 2))
        ):
            if ch in letters:
                return self.l + (letters.index(ch) + indent) * self.w, self.row(r)

    def type(self, text):
        for ch in text:
            tap(*self.letter(ch))
        time.sleep(1.5)

    def pick(self, language):
        """Holds 🌐 until its list shows and lets go on language (#526): a tap goes only to the next one,
        and Android's language order differs between devices."""
        at = (int(self.l + 3 * self.w), int(self.row(3)))
        adb("shell", "input", "motionevent", "DOWN", *map(str, at))
        time.sleep(1)
        b = next((b for t, b, _ in nodes() if t == language), None)
        to = ((b[0] + b[2]) // 2, (b[1] + b[3]) // 2) if b else at
        adb("shell", "input", "motionevent", "MOVE", *map(str, to))
        adb("shell", "input", "motionevent", "UP", *map(str, to))
        time.sleep(2)
        if not b:
            raise SystemExit(f"no {language} in the globe's list")

    def bottom(self, column):
        tap(self.l + column * self.w, self.row(3))
        time.sleep(1.5)


def open_field(app, clip=None):
    adb("shell", "input", "keyevent", "KEYCODE_BACK")
    adb("shell", "input", "keyevent", "KEYCODE_BACK")
    pkg, ime, _, _ = APPS[app]
    adb("shell", "ime", "set", f"{pkg}/{ime}")
    extra = ["--es", "clip", clip] if clip else []
    adb("shell", "am", "start", "-W", "-f", "0x10008000", "-n", FIELD, *extra)
    time.sleep(1)
    return Keys(frame(app))


def shot(name, top):
    path = os.path.join(outdir, name + ".png")
    with open(path, "wb") as f:
        f.write(
            subprocess.run(
                ["adb", "-s", serial, "exec-out", "screencap", "-p"],
                capture_output=True,
            ).stdout
        )
    img = Image.open(path)
    img = img.crop((0, max(0, top), img.width, img.height))
    scale = min(1, 1000 / img.width, 1000 / img.height) * 0.5
    img.resize((int(img.width * scale), int(img.height * scale)), Image.LANCZOS).save(
        path
    )


def chinese_ready(app, k):
    """Waits (Chinese sets itself up on its first start) until nihao has candidates."""
    for _ in range(40):
        k = open_field(app)
        k.type("nihao")
        if any(t in ("你好",) for t, _, _ in nodes()):
            return k
        time.sleep(5)
    raise SystemExit(f"{app}: no 你好 for nihao")


INCOGNITO = ("Incognito", "无痕模式", "シークレットモード")
ALL_ACTIONS = ("All Actions", "所有操作项", "アクションリスト", "すべての操作")


def action_bar():
    """Opens the action bar, unless it is open already: on both keyboards that is a saved setting."""
    if not {t for t, _, _ in nodes()} & set(ALL_ACTIONS):
        tap_label("Open Action Bar", "打开操作栏", "アクションバーを開く")


def close_action_bar():
    if {t for t, _, _ in nodes()} & set(ALL_ACTIONS):
        tap_label("Close Action Bar", "关闭操作栏", "アクションバーを閉じる")


def menu(app):
    # The bar is labelled in the keyboard's language.
    action_bar()
    tap_label(*ALL_ACTIONS)


def tile(app, *labels):
    """All Actions' tile, by its name on either keyboard"""
    open_field(app)
    menu(app)
    tap_label(*labels)


def run(app, mode):
    # Shots take the bar, the floating pinyin and some of the field above the keys
    k = open_field(app)

    def step(state, do, above=520):
        """One screenshot of the keyboard and above pixels over its keys; a state that fails is noted in
        the page instead of stopping the run."""
        if ONLY and state not in ONLY:
            return
        try:
            do()
            shot(f"{mode}-{state}-{app}", k.t - above)
        except (SystemExit, KeyError, ValueError, subprocess.SubprocessError) as e:
            failed[f"{mode}-{state}-{app}"] = str(e)
            print(f"{mode}-{state}-{app}: {e}", flush=True)

    step("en", lambda: None)
    step("en-words", lambda: k.type("hel"))
    step("en-next", lambda: (k.type("lo"), k.bottom(5.5), time.sleep(3)))
    k = open_field(app)

    def caps():
        # A double tap 100 ms apart in one monkey run: two `input tap`s are too slow for it
        x, y = int(k.l + 0.75 * k.w), int(k.row(2))
        script = f"type= raw events\ncount= 1\nspeed= 1.0\nstart data >>\nTap({x},{y})\nUserWait(100)\nTap({x},{y})\n"
        path = os.path.join(outdir, "caps-taps.txt")
        with open(path, "w") as f:
            f.write(script)
        adb("push", path, "/data/local/tmp/sebtype-caps-taps.txt")
        os.remove(path)
        adb("shell", "monkey", "-f", "/data/local/tmp/sebtype-caps-taps.txt", "1")
        adb("shell", "rm", "/data/local/tmp/sebtype-caps-taps.txt")
        time.sleep(1)

    step("caps", caps)
    step("action-bar", lambda: (open_field(app), action_bar()))
    step("all-actions", lambda: (open_field(app), menu(app)))
    step("emoji", lambda: tile(app, "Emojis", "Emoji", "表情符号"))
    # Search's results sit above the keys, which type into it
    step(
        "emoji-search",
        lambda: (
            tile(app, "Emojis", "Emoji", "表情符号"),
            tap_label("Search"),
            k.type("smile"),
        ),
        above=1100,
    )

    # Clipboard history on (it is off after an install), then a copy made in the field app
    def clipboard():
        tile(app, "Clipboard Manager", "Clipboard", "Clipboard History", "剪贴板管理器")
        # Turned on once: the dark run finds it on from the light one.
        shown = {t for t, _, _ in nodes()}
        if "Clipboard history is off" in shown:
            tap_label("Keep clipboard history")
        elif "Enable Clipboard History" in shown:
            tap_label("Enable Clipboard History")
        open_field(app, clip="sebclip-example")
        time.sleep(3)
        tile(app, "Clipboard Manager", "Clipboard", "Clipboard History", "剪贴板管理器")

    step("clipboard", clipboard)
    step(
        "clipboard-search",
        lambda: (
            tile(
                app,
                "Clipboard Manager",
                "Clipboard",
                "Clipboard History",
                "剪贴板管理器",
            ),
            tap_label("Search clipboard", "Search clipboard…"),
            k.type("seb"),
        ),
        above=1100,
    )
    step(
        "edit-actions",
        lambda: (open_field(app), menu(app), tap_label("Edit actions", "编辑快捷方式")),
    )
    step("modes", lambda: tile(app, "Keyboard Modes", "键盘模式"))

    def pick_mode(*labels):
        tile(app, "Keyboard Modes", "键盘模式")
        tap_label(*labels)

    for state, labels in (
        ("one-handed", ("One Hand", "One-handed")),
        ("split", ("Split",)),
        ("floating", ("Float", "Floating")),
    ):
        step(state, lambda labels=labels: (pick_mode(*labels), open_field(app)))
        try:
            pick_mode("Standard")
        except SystemExit as e:
            print(f"{state}: back to Standard: {e}", flush=True)
    step("resize", lambda: pick_mode("Resize Keyboard"))
    step("quick-clip", lambda: (open_field(app, clip="sebclip-quick"), time.sleep(3)))

    def incognito():
        open_field(app)
        action_bar()
        tap_label(*INCOGNITO)
        close_action_bar()

    if not ONLY or "incognito" in ONLY:
        step("incognito", incognito)
        try:
            incognito()
        except SystemExit as e:
            print(f"incognito: back off: {e}", flush=True)
    k = open_field(app)
    close_action_bar()
    step("symbols", lambda: k.bottom(0.75))  # ?123
    k.bottom(0.75)  # ABC
    x, y = k.letter("e")
    hold = subprocess.Popen(
        [
            "adb",
            "-s",
            serial,
            "shell",
            "input",
            "swipe",
            *map(str, (int(x), int(y), int(x), int(y))),
            "2500",
        ]
    )
    step("long-press", lambda: time.sleep(1.4))
    hold.wait()
    open_field(app).pick("中文")
    step("zh", lambda: chinese_ready(app, k))
    step("zh-menu", lambda: (open_field(app), menu(app)))
    open_field(app).pick("日本語")  # a new field closes the menu
    step("ja-empty", lambda: open_field(app))
    step("ja", lambda: (open_field(app).type("nihongo"), time.sleep(2)))
    open_field(app).pick("English")  # for the next run


failed = {}
os.makedirs(outdir, exist_ok=True)
adb("install", "-r", field_apk, timeout=300)
try:
    # One app at a time: both are dev.sebb.sebtype, so each install replaces the other (#262).
    for app, (pkg, ime, _, apk) in TAKEN.items():
        adb("uninstall", pkg)
        adb("install", apk, timeout=300)
        for _ in range(15):
            if f"{pkg}/{ime}" in adb("shell", "ime", "list", "-a", "-s"):
                break
            time.sleep(2)
        adb("shell", "ime", "enable", f"{pkg}/{ime}")
        # SebType has one look in light and dark mode (Picnic.kt); MODES=light leaves dark out
        for mode in os.environ.get("MODES", "light,dark").split(","):
            adb("shell", "cmd", "uimode", "night", "yes" if mode == "dark" else "no")
            time.sleep(2)
            run(app, mode)
finally:
    adb("shell", "cmd", "uimode", "night", "no")
    adb("shell", "input", "keyevent", "KEYCODE_BACK")

rows = "\n".join(
    f"<tr><th>{label}<br><small>{mode}</small></th>"
    + "".join(
        f"<td>not taken: {failed[n]}</td>"
        if (n := f"{mode}-{state}-{app}") in failed
        else f'<td><img src="{n}.png"></td>'
        for app in APPS
    )
    + "</tr>"
    for mode in ("light", "dark")
    for state, label in STATES
    # States never taken in OUTDIR (ONLY left them out) stay off the page
    if any(
        f"{mode}-{state}-{app}" in failed
        or os.path.exists(os.path.join(outdir, f"{mode}-{state}-{app}.png"))
        for app in APPS
    )
)
with open(os.path.join(outdir, "index.html"), "w", encoding="utf-8") as f:
    f.write(f"""<!doctype html><meta charset="utf-8"><title>SebType: today's keyboard and the new one</title>
<style>body{{font-family:sans-serif;background:#eee}} td,th{{padding:6px;vertical-align:top}} img{{width:100%;max-width:480px;border:1px solid #ccc}}</style>
<h1>Today's keyboard (left) and the new one (right)</h1>
<table><tr><th></th><th>Today (FUTO-based)</th><th>New</th></tr>
{rows}
</table>
""")
print(os.path.join(outdir, "index.html"))
