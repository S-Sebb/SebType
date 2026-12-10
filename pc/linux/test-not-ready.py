# test-not-ready.sh's checks, inside its nested KWin: types into private sebtype-im over IBus portal,
# reads the tray key from dev.sebb.SebType.Control1 State, saves the screen (spectacle) and popup (from X).
# Results: <out>/results.txt, exit 1 if a check fails.
import subprocess
import sys
import time

import dbus
import numpy as np
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib
from PIL import Image
from Xlib import X, display

out = sys.argv[1]
failed = 0
IBUS_RELEASE_MASK = 1 << 30


def result(name, ok, why):
    global failed
    failed += not ok
    line = f"{'PASS' if ok else 'FAIL'} {name}: {why}"
    print(line, flush=True)
    with open(f"{out}/results.txt", "a") as f:
        f.write(line + "\n")


bus = dbus.SessionBus(mainloop=DBusGMainLoop())

for _ in range(100):
    try:
        dbus.Interface(
            bus.get_object("dev.sebb.SebType", "/dev/sebb/SebType"),
            "dev.sebb.SebType.Control1",
        ).State()
        break
    except dbus.DBusException:
        time.sleep(0.1)

core = dbus.Interface(
    bus.get_object("dev.sebb.SebType", "/dev/sebb/SebType"),
    "dev.sebb.SebType.Control1",
)
portal = dbus.Interface(
    bus.get_object("org.freedesktop.portal.IBus", "/org/freedesktop/IBus"),
    "org.freedesktop.IBus.Portal",
)
path = str(portal.CreateInputContext("kate"))
ic = dbus.Interface(
    bus.get_object("org.freedesktop.portal.IBus", path),
    "org.freedesktop.IBus.InputContext",
)
ic.SetCapabilities(dbus.UInt32((1 << 0) | (1 << 3)))
ic.FocusIn()
ic.SetCursorLocation(dbus.Int32(120), dbus.Int32(640), dbus.Int32(1), dbus.Int32(20))
typed = []
ic.connect_to_signal("CommitText", lambda text: typed.append(str(text[2])))


def pump():
    while GLib.MainContext.default().iteration(False):
        pass


def key(sym):
    taken = ic.ProcessKeyEvent(dbus.UInt32(sym), dbus.UInt32(0), dbus.UInt32(0))
    ic.ProcessKeyEvent(dbus.UInt32(sym), dbus.UInt32(0), dbus.UInt32(IBUS_RELEASE_MASK))
    return bool(taken)


def icon():
    return str(core.State()[3])


def wait_icon(want, secs):
    end = time.time() + secs
    while icon() != want and time.time() < end:
        time.sleep(0.1)
    return icon()


def shot(name):
    subprocess.run(
        ["spectacle", "-b", "-n", "-f", "-o", f"{out}/{name}.png"],
        stderr=subprocess.DEVNULL,
        timeout=30,
    )


disp = display.Display()


def popup(name):
    """sebtype-im's X11Popup window, saved while it shows; its size, or None."""
    for _ in range(40):
        for w in disp.screen().root.query_tree().children:
            if (
                w.get_attributes().map_state != X.IsViewable
                or (w.get_wm_class() or ("",))[0] != "sebtype-im"
            ):
                continue
            g = w.get_geometry()
            if g.width <= 20:
                continue
            time.sleep(0.15)
            g = w.get_geometry()
            px = np.frombuffer(
                w.get_image(0, 0, g.width, g.height, X.ZPixmap, 0xFFFFFFFF).data,
                np.uint8,
            )
            b, gr, r, a = (
                c.astype(np.int32)
                for c in px.reshape(g.height, g.width, 4).transpose(2, 0, 1)
            )
            rgb = np.dstack([c + (255 - a) for c in (r, gr, b)]).clip(0, 255)
            Image.fromarray(rgb.astype(np.uint8)).save(f"{out}/{name}-popup.png")
            return f"{g.width} x {g.height}"
        time.sleep(0.05)
    return None


time.sleep(2)  # Plasma system tray takes in sebtype-im's StatusNotifierItem
core.SetLanguage("zh")
ready = wait_icon("sebtype-zh", 30)
key(ord("n"))
key(ord("i"))
popup("zh-box")
key(0xFF1B)
time.sleep(1.5)
shot("zh")
result("chinese-ready", ready == "sebtype-zh", f"key {ready}")

pump()
typed.clear()
for k in "ni ":
    key(ord(k))
time.sleep(0.3)
pump()
result(
    "chinese-types",
    typed == ["你"],
    f"ni + Space typed {typed}",
)

core.SetLanguage("ja")
time.sleep(1.5)
ja = icon()
shot("hira")
result("japanese-ready", ja == "sebtype-hira", f"key {ja}")

core.SetLanguage("en")
time.sleep(1.5)
en = icon()
shot("en")
result("english-ready", en == "sebtype-en", f"key {en}")


def screen(name):
    return np.asarray(Image.open(f"{out}/{name}.png").convert("RGBA")).astype(np.int32)


def drawn(px):
    return px[..., 3].min() == 255 and px[..., :3].reshape(-1, 3).std(axis=0).max() > 20


moved = np.abs(screen("zh") - screen("hira")).sum(axis=2) > 30
ys, xs = np.nonzero(moved)
cut = []
if len(xs):
    pad = 8
    box = (xs.min() - pad, ys.min() - pad, xs.max() + 1 + pad, ys.max() + 1 + pad)
    for name in ("zh", "hira", "en"):
        tray = Image.open(f"{out}/{name}.png").convert("RGBA").crop(box)
        tray.save(f"{out}/{name}-tray.png")
        px = np.asarray(tray).astype(np.int32)
        if drawn(px):
            cut.append(name)
result(
    "tray-pictures",
    len(cut) == 3,
    f"key at {box[:2]}, {box[2] - box[0]} x {box[3] - box[1]} px, drawn in {', '.join(cut) or 'none'}"
    if len(xs)
    else "中 and あ show the same screen",
)
sys.exit(1 if failed else 0)
