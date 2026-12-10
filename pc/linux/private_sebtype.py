"""A private standalone sebtype-im daemon on the session D-Bus, for tests that type into it
(test-forget.py, test-learned-sync.py, perf-sebtype.py). Run inside a private D-Bus session,
never the desktop's."""

import os
import signal
import subprocess
import time

import dbus
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

bus = dbus.SessionBus(mainloop=DBusGMainLoop())
SYMS = {" ": 0x20, "\n": 0xFF0D, "\x1b": 0xFF1B, "\t": 0xFF09}
IBUS_RELEASE_MASK = 1 << 30
# IBus capabilities: PREEDIT (1<<0) | AUX (1<<1) | LOOKUP (1<<2) | FOCUS (1<<3)
DEFAULT_CAP = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3)


class SebTypeDaemon:
    def __init__(self, log_path, headless=True, capability=DEFAULT_CAP):
        exe = os.environ.get("SEBTYPE_IM", "sebtype-im")
        cmd = [exe] + (["--headless"] if headless else [])
        with open(log_path, "w") as log:
            self.p = subprocess.Popen(cmd, stdout=log, stderr=subprocess.STDOUT)
        for _ in range(150):
            if self.p.poll() is not None:
                raise RuntimeError(f"sebtype-im exited with {self.p.returncode}")
            if not bus.name_has_owner("dev.sebb.SebType") or not bus.name_has_owner(
                "org.freedesktop.portal.IBus"
            ):
                time.sleep(0.1)
                continue
            try:
                self.core = dbus.Interface(
                    bus.get_object("dev.sebb.SebType", "/dev/sebb/SebType"),
                    "dev.sebb.SebType.Control1",
                )
                self.core.State()
                break
            except dbus.DBusException:
                time.sleep(0.1)
        else:
            raise RuntimeError("sebtype-im did not come up on D-Bus")

        portal = dbus.Interface(
            bus.get_object("org.freedesktop.portal.IBus", "/org/freedesktop/IBus"),
            "org.freedesktop.IBus.Portal",
        )
        self.ic_path = str(portal.CreateInputContext("sebtype-test"))
        self.ic = dbus.Interface(
            bus.get_object("org.freedesktop.portal.IBus", self.ic_path),
            "org.freedesktop.IBus.InputContext",
        )
        self.ic.SetCapabilities(dbus.UInt32(capability))
        self.ic.FocusIn()
        self.typed = []
        self.ic.connect_to_signal(
            "CommitText", lambda text: self.typed.append(str(text[2]))
        )

    def focus(self):
        self.ic.FocusIn()

    def key(self, ch, state=0):
        sym = SYMS.get(ch, ord(ch))
        taken = bool(
            self.ic.ProcessKeyEvent(
                dbus.UInt32(sym), dbus.UInt32(0), dbus.UInt32(state)
            )
        )
        self.ic.ProcessKeyEvent(
            dbus.UInt32(sym),
            dbus.UInt32(0),
            dbus.UInt32(state | IBUS_RELEASE_MASK),
        )
        return taken

    def pump(self):
        while GLib.MainContext.default().iteration(False):
            pass

    def type(self, keys):
        """What typing these keys commits."""
        self.pump()
        self.typed.clear()
        for ch in keys:
            self.key(ch)
            time.sleep(0.03)
        time.sleep(0.2)
        self.pump()
        return "".join(self.typed)

    def language(self, lang):
        """Switches to lang and waits until its engine takes keys."""
        self.core.SetLanguage(lang)
        for _ in range(100):
            taken = self.key("n" if lang == "zh" else "a")
            self.key("\x1b")
            if taken:
                return True
            time.sleep(0.1)
        return False

    def stop(self):
        try:
            self.core.Quit()
            self.p.wait(timeout=15)
            return
        except Exception:
            pass
        self.p.send_signal(signal.SIGTERM)
        self.p.wait(60)
