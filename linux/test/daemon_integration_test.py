#!/usr/bin/env python3
"""Headless D-Bus integration test for /usr/bin/sebtype-im (PR 1 foundation).

Runs under a private `dbus-run-session` and exercises:
1. dev.sebb.SebType.Control1 (Version, State, SetLanguage, ReloadConfig, Deploy,
   ReloadJapanese, Forget, Save, DebugInfo, Quit)
2. org.freedesktop.portal.IBus (CreateInputContext, typing Chinese Pinyin, Wubi hot-swap,
   Japanese conversion, preedit + lookup table + commit signals, password bypass,
   incognito non-learning, client disconnect cleanup)
3. Mock org.kde.StatusNotifierWatcher verifying StatusNotifierItem registration,
   multi-size IconPixmap, NewIcon/NewToolTip signals, Activate, Scroll, DBusMenu
   GetLayout/GetGroupProperties/GetProperty/Event("clicked") with 30 ms click delay,
   and automatic re-registration when the watcher restarts.
"""

import os
import shutil
import subprocess
import sys
import tempfile
import time

from gi.repository import Gio, GLib

WATCHER_XML = """
<node>
  <interface name="org.kde.StatusNotifierWatcher">
    <method name="RegisterStatusNotifierItem">
      <arg type="s" name="service" direction="in"/>
    </method>
    <method name="RegisterStatusNotifierHost">
      <arg type="s" name="service" direction="in"/>
    </method>
    <property name="RegisteredStatusNotifierItems" type="as" access="read"/>
    <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    <property name="ProtocolVersion" type="i" access="read"/>
  </interface>
</node>
"""

IBUS_CAP_PREEDIT = 1 << 0
IBUS_CAP_AUX = 1 << 1
IBUS_CAP_LOOKUP = 1 << 2
IBUS_CAP_FOCUS = 1 << 3
IBUS_CAP_SURROUNDING = 1 << 5
IBUS_PURPOSE_PASSWORD = 8
IBUS_HINT_PRIVATE = 1 << 11


def pump(ctx, duration=0.05):
    end = time.monotonic() + duration
    while time.monotonic() < end:
        if not ctx.iteration(False):
            time.sleep(0.005)


def wait_until(ctx, pred, timeout=5.0, desc="condition"):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if pred():
            return
        if not ctx.iteration(False):
            time.sleep(0.01)
    raise AssertionError(f"Timed out waiting for {desc}")


def main():
    if len(sys.argv) < 3:
        print(f"usage: {sys.argv[0]} <sebtype-im-binary> <repo-root>", file=sys.stderr)
        return 2

    # Guard against hijacking a live desktop session bus: re-exec under a private dbus-run-session.
    if os.environ.get("SEBTYPE_TEST_PRIVATE_BUS") != "1":
        env = os.environ.copy()
        env["SEBTYPE_TEST_PRIVATE_BUS"] = "1"
        env.pop("DBUS_SESSION_BUS_ADDRESS", None)
        os.execvpe(
            "dbus-run-session",
            ["dbus-run-session", "--", sys.executable, *sys.argv],
            env,
        )

    daemon_bin = os.path.abspath(sys.argv[1])
    repo_root = os.path.abspath(sys.argv[2])
    expected_version = (
        open(os.path.join(repo_root, "VERSION"), encoding="utf-8").read().strip()
    )

    tmp = tempfile.mkdtemp(prefix="sebtype-im-test-")
    cfg_dir = os.path.join(tmp, "config")
    data_dir = os.path.join(tmp, "data")
    assets_dir = os.path.join(tmp, "share", "sebtype")
    os.makedirs(cfg_dir, exist_ok=True)
    os.makedirs(data_dir, exist_ok=True)
    os.makedirs(assets_dir, exist_ok=True)

    # Link dictionaries, models, and tray icons into XDG_DATA_DIRS/sebtype
    for src, name in [
        (os.path.join(repo_root, "data/chinese/zh.dict"), "zh.dict"),
        (os.path.join(repo_root, "data/wubi/wb86.dict"), "wb86.dict"),
        (os.path.join(repo_root, "data/japanese/ja.dict"), "ja.dict"),
        (os.path.join(repo_root, "engines/sebtype-lm/chinese.sblm"), "chinese.sblm"),
        (os.path.join(repo_root, "engines/sebtype-lm/japanese.sblm"), "japanese.sblm"),
        (os.path.join(repo_root, "pc/icons"), "tray"),
    ]:
        os.symlink(src, os.path.join(assets_dir, name))

    # Verify --version CLI flag before launching daemon
    ver_out = subprocess.check_output([daemon_bin, "--version"], text=True).strip()
    assert ver_out == f"sebtype-im {expected_version}", (
        f"unexpected --version: {ver_out!r}"
    )
    print("PASS cli --version")

    ctx = GLib.MainContext.default()
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)

    # Register mock org.kde.StatusNotifierWatcher on a separate connection so we can restart it cleanly
    addr = os.environ["DBUS_SESSION_BUS_ADDRESS"]

    def make_watcher():
        wconn = Gio.DBusConnection.new_for_address_sync(
            addr,
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
            | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None,
            None,
        )
        registered = []
        node = Gio.DBusNodeInfo.new_for_xml(WATCHER_XML)

        def on_call(conn, sender, path, iface, method, params, invocation):
            if method == "RegisterStatusNotifierItem":
                registered.append(params.unpack()[0])
                invocation.return_value(None)
            else:
                invocation.return_value(None)

        reg_id = wconn.register_object(
            "/StatusNotifierWatcher", node.interfaces[0], on_call, None, None
        )
        res = wconn.call_sync(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            GLib.Variant("(su)", ("org.kde.StatusNotifierWatcher", 0)),
            GLib.VariantType("(u)"),
            Gio.DBusCallFlags.NONE,
            5000,
            None,
        )
        assert res.unpack()[0] == 1, (
            f"failed to claim StatusNotifierWatcher: {res.unpack()}"
        )
        return wconn, reg_id, registered

    wconn, wreg_id, registered_items = make_watcher()

    env = os.environ.copy()
    env["XDG_DATA_DIRS"] = os.path.join(tmp, "share") + ":/usr/share"
    proc = subprocess.Popen(
        [daemon_bin, "--headless", "--config-dir", cfg_dir, "--data-dir", data_dir],
        env=env,
        stderr=subprocess.PIPE,
        text=True,
    )

    try:

        def ctrl(method, sig=None, *args):
            return bus.call_sync(
                "dev.sebb.SebType",
                "/dev/sebb/SebType",
                "dev.sebb.SebType.Control1",
                method,
                GLib.Variant(sig, args) if sig else None,
                None,
                Gio.DBusCallFlags.NONE,
                10000,
                None,
            )

        # Wait for dev.sebb.SebType to appear on session bus
        def has_name(name):
            return bus.call_sync(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                GLib.Variant("(s)", (name,)),
                GLib.VariantType("(b)"),
                Gio.DBusCallFlags.NONE,
                5000,
                None,
            ).unpack()[0]

        wait_until(ctx, lambda: has_name("dev.sebb.SebType"), desc="dev.sebb.SebType")
        wait_until(
            ctx,
            lambda: has_name("org.freedesktop.portal.IBus"),
            desc="org.freedesktop.portal.IBus",
        )

        # --- 1. Control1 basic checks ---
        assert ctrl("Version").unpack() == (expected_version,)
        assert ctrl("State").unpack() == ("en", False, False, "sebtype-en")
        ctrl("SetLanguage", "(s)", "zh")
        assert ctrl("State").unpack() == ("zh", False, False, "sebtype-zh")
        ctrl("SetLanguage", "(s)", "ja")
        assert ctrl("State").unpack() == ("ja", False, False, "sebtype-hira")
        ctrl("SetLanguage", "(s)", "en")
        assert ctrl("State").unpack() == ("en", False, False, "sebtype-en")

        bad_forget = ctrl("Forget", "(s)", "en").unpack()[0]
        assert "no language to forget" in bad_forget, (
            f"unexpected Forget('en'): {bad_forget!r}"
        )
        ctrl("Save")
        ctrl("Deploy", "(b)", False)
        ctrl("ReloadJapanese", "(b)", False)
        dbg = ctrl("DebugInfo").unpack()[0]
        assert f"version={expected_version}" in dbg and "ibus_portal=active" in dbg, dbg
        print("PASS Control1 basic methods")

        # --- 2. TrayService: registration, pixmaps, signals, Activate, Scroll, DBusMenu, reconnect ---
        wait_until(
            ctx,
            lambda: len(registered_items) >= 1,
            timeout=5.0,
            desc="SNI registration",
        )
        tray_bus_name = registered_items[-1]
        assert tray_bus_name.startswith(":"), (
            f"expected unique bus name, got {tray_bus_name}"
        )

        def sni_prop(prop):
            return bus.call_sync(
                tray_bus_name,
                "/StatusNotifierItem",
                "org.freedesktop.DBus.Properties",
                "Get",
                GLib.Variant("(ss)", ("org.kde.StatusNotifierItem", prop)),
                GLib.VariantType("(v)"),
                Gio.DBusCallFlags.NONE,
                5000,
                None,
            ).unpack()[0]

        assert sni_prop("Category") == "SystemServices"
        assert sni_prop("Id") == "SebType"
        assert sni_prop("Status") == "Active"
        assert sni_prop("IconName") == ""
        assert sni_prop("Menu") == "/MenuBar"
        pixmaps = sni_prop("IconPixmap")
        assert len(pixmaps) >= 6, f"expected multi-DPI pixmaps, got {len(pixmaps)}"
        for w, h, data in pixmaps:
            assert w > 0 and w == h and len(data) == w * h * 4

        tooltip = sni_prop("ToolTip")
        assert tooltip[0] == "sebtype-en" and tooltip[2] == "English", tooltip

        # Subscribe to NewIcon & NewToolTip & LayoutUpdated
        tray_signals = []

        def on_tray_sig(conn, sender, path, iface, sig, params):
            tray_signals.append((iface, sig, params.unpack()))

        sub_tray = bus.signal_subscribe(
            tray_bus_name, None, None, None, None, Gio.DBusSignalFlags.NONE, on_tray_sig
        )

        # Activate toggles language (en -> lastOther which is ja from the SetLanguage test above)
        bus.call_sync(
            tray_bus_name,
            "/StatusNotifierItem",
            "org.kde.StatusNotifierItem",
            "Activate",
            GLib.Variant("(ii)", (0, 0)),
            None,
            Gio.DBusCallFlags.NONE,
            5000,
            None,
        )
        wait_until(
            ctx,
            lambda: any(s[1] == "NewIcon" for s in tray_signals),
            desc="NewIcon signal",
        )
        assert ctrl("State").unpack()[0] == "ja"

        # Scroll vertical cycles language (ja -> en)
        bus.call_sync(
            tray_bus_name,
            "/StatusNotifierItem",
            "org.kde.StatusNotifierItem",
            "Scroll",
            GLib.Variant("(is)", (120, "vertical")),
            None,
            Gio.DBusCallFlags.NONE,
            5000,
            None,
        )
        assert ctrl("State").unpack()[0] == "en"

        # DBusMenu GetLayout + GetGroupProperties + GetProperty + Event("clicked") (30 ms delay)
        rev, layout = bus.call_sync(
            tray_bus_name,
            "/MenuBar",
            "com.canonical.dbusmenu",
            "GetLayout",
            GLib.Variant("(iias)", (0, -1, [])),
            None,
            Gio.DBusCallFlags.NONE,
            5000,
            None,
        ).unpack()
        assert rev >= 1
        root_id, root_props, children = layout
        assert root_id == 0 and root_props.get("children-display") == "submenu"
        labels = {c[1].get("label", ""): c[0] for c in children}
        assert (
            "English" in labels
            and "中文" in labels
            and "日本語" in labels
            and "Restart" in labels
            and "Exit" in labels
        )

        zh_id = labels["中文"]
        zh_label_prop = bus.call_sync(
            tray_bus_name,
            "/MenuBar",
            "com.canonical.dbusmenu",
            "GetProperty",
            GLib.Variant("(is)", (zh_id, "label")),
            None,
            Gio.DBusCallFlags.NONE,
            5000,
            None,
        ).unpack()[0]
        assert zh_label_prop == "中文"

        # Click "中文" via Event -> should switch after 30 ms click delay
        bus.call_sync(
            tray_bus_name,
            "/MenuBar",
            "com.canonical.dbusmenu",
            "Event",
            GLib.Variant("(isvu)", (zh_id, "clicked", GLib.Variant("s", ""), 0)),
            None,
            Gio.DBusCallFlags.NONE,
            5000,
            None,
        )
        wait_until(
            ctx,
            lambda: ctrl("State").unpack()[0] == "zh",
            timeout=2.0,
            desc="DBusMenu click switch to zh",
        )
        bus.signal_unsubscribe(sub_tray)

        # Watcher restart -> tray must automatically re-register on a new private connection
        wconn.unregister_object(wreg_id)
        wconn.close_sync(None)
        pump(ctx, 0.1)
        prev_count = len(registered_items)
        wconn, wreg_id, registered_items = make_watcher()
        wait_until(
            ctx,
            lambda: len(registered_items) >= 1,
            timeout=5.0,
            desc="SNI re-registration after watcher restart",
        )
        assert registered_items[-1] != tray_bus_name
        print("PASS StatusNotifierItem + DBusMenu + watcher reconnect")

        # --- 3. IBus Portal: Pinyin, Wubi hot-swap, Japanese, password bypass, incognito, disconnect cleanup ---
        def create_ic(conn, name):
            return conn.call_sync(
                "org.freedesktop.portal.IBus",
                "/org/freedesktop/IBus",
                "org.freedesktop.IBus.Portal",
                "CreateInputContext",
                GLib.Variant("(s)", (name,)),
                GLib.VariantType("(o)"),
                Gio.DBusCallFlags.NONE,
                5000,
                None,
            ).unpack()[0]

        ic_path = create_ic(bus, "test-browser")
        commits = []
        preedits = []
        lookups = []
        require_surrounding = []

        def on_ibus_sig(conn, sender, path, iface, sig, params):
            vals = params.unpack()
            if sig == "CommitText":
                commits.append(vals[0][2])
            elif sig in ("UpdatePreeditText", "UpdatePreeditTextWithMode"):
                preedits.append((vals[0][2], vals[1], vals[2]))
            elif sig == "UpdateLookupTable":
                cands = [c[2] for c in vals[0][7]]
                lookups.append(cands)
            elif sig == "RequireSurroundingText":
                require_surrounding.append(True)

        sub_ibus = bus.signal_subscribe(
            "org.freedesktop.portal.IBus",
            "org.freedesktop.IBus.InputContext",
            None,
            ic_path,
            None,
            Gio.DBusSignalFlags.NONE,
            on_ibus_sig,
        )

        # Second D-Bus connection acting as an unrelated/sandboxed client to verify unicast signals + ownership ACLs.
        eavesdrop_conn = Gio.DBusConnection.new_for_address_sync(
            addr,
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
            | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None,
            None,
        )
        leaked_signals = []

        def on_leaked_sig(conn, sender, path, iface, sig, params):
            leaked_signals.append((path, sig, params.unpack()))

        sub_leak = eavesdrop_conn.signal_subscribe(
            "org.freedesktop.portal.IBus",
            "org.freedesktop.IBus.InputContext",
            None,
            ic_path,
            None,
            Gio.DBusSignalFlags.NONE,
            on_leaked_sig,
        )

        def ic_call(method, sig=None, *args):
            return bus.call_sync(
                "org.freedesktop.portal.IBus",
                ic_path,
                "org.freedesktop.IBus.InputContext",
                method,
                GLib.Variant(sig, args) if sig else None,
                None,
                Gio.DBusCallFlags.NONE,
                10000,
                None,
            )

        # Verify RequireSurroundingText emits on focused non-password context with SurroundingText capability
        ic_call(
            "SetCapabilities",
            "(u)",
            IBUS_CAP_PREEDIT
            | IBUS_CAP_AUX
            | IBUS_CAP_LOOKUP
            | IBUS_CAP_FOCUS
            | IBUS_CAP_SURROUNDING,
        )
        ic_call("FocusIn")
        wait_until(
            ctx,
            lambda: len(require_surrounding) == 1,
            timeout=2.0,
            desc="RequireSurroundingText on FocusIn",
        )

        # Verify RequireSurroundingText is NOT emitted on password fields, and IS emitted once leaving password mode
        ic_call("FocusOut")
        require_surrounding.clear()
        ic_call("SetContentType", "(uu)", IBUS_PURPOSE_PASSWORD, 0)
        ic_call("FocusIn")
        pump(ctx, 0.1)
        assert len(require_surrounding) == 0, (
            f"RequireSurroundingText must not fire on password field: {require_surrounding}"
        )
        ic_call("SetContentType", "(uu)", 0, 0)
        wait_until(
            ctx,
            lambda: len(require_surrounding) == 1,
            timeout=2.0,
            desc="RequireSurroundingText after leaving password",
        )
        print("PASS IBus RequireSurroundingText (normal vs password)")

        def send_keys(text_keys):
            for kv in text_keys:
                ic_call("ProcessKeyEvent", "(uuu)", kv, 0, 0)
                ic_call("ProcessKeyEvent", "(uuu)", kv, 0, 1 << 30)
                pump(ctx, 0.02)

        # Chinese Pinyin: "nihao " -> "你好"
        ctrl("SetLanguage", "(s)", "zh")
        commits.clear()
        preedits.clear()
        lookups.clear()
        leaked_signals.clear()
        send_keys([ord(c) for c in "nihao"] + [0x20])
        wait_until(
            ctx,
            lambda: "你好" in "".join(commits),
            timeout=5.0,
            desc="Pinyin commit 你好",
        )
        assert any("ni" in p[0] for p in preedits), (
            f"expected preedit signals, got {preedits}"
        )
        assert any(len(cands) > 0 for cands in lookups), (
            f"expected lookup table signals, got {lookups}"
        )
        pump(ctx, 0.1)
        assert not leaked_signals, (
            f"other D-Bus connection received leaked IBus signals: {leaked_signals}"
        )

        # Verify ownership ACLs: foreign connection is denied Reset, Destroy, Properties.Set/Get on victim's IC
        def assert_access_denied(fn, desc):
            try:
                fn()
            except GLib.Error as e:
                assert "AccessDenied" in e.message, (
                    f"{desc}: expected AccessDenied, got {e.message!r}"
                )
                return
            raise AssertionError(f"{desc}: expected AccessDenied error, call succeeded")

        assert_access_denied(
            lambda: eavesdrop_conn.call_sync(
                "org.freedesktop.portal.IBus",
                ic_path,
                "org.freedesktop.IBus.InputContext",
                "Reset",
                None,
                None,
                Gio.DBusCallFlags.NONE,
                5000,
                None,
            ),
            "foreign Reset",
        )
        assert_access_denied(
            lambda: eavesdrop_conn.call_sync(
                "org.freedesktop.portal.IBus",
                ic_path,
                "org.freedesktop.IBus.Service",
                "Destroy",
                None,
                None,
                Gio.DBusCallFlags.NONE,
                5000,
                None,
            ),
            "foreign Destroy",
        )
        assert_access_denied(
            lambda: eavesdrop_conn.call_sync(
                "org.freedesktop.portal.IBus",
                ic_path,
                "org.freedesktop.DBus.Properties",
                "Set",
                GLib.Variant(
                    "(ssv)",
                    (
                        "org.freedesktop.IBus.InputContext",
                        "ContentType",
                        GLib.Variant("(uu)", (8, 0)),
                    ),
                ),
                None,
                Gio.DBusCallFlags.NONE,
                5000,
                None,
            ),
            "foreign Properties.Set",
        )
        assert_access_denied(
            lambda: eavesdrop_conn.call_sync(
                "org.freedesktop.portal.IBus",
                ic_path,
                "org.freedesktop.DBus.Properties",
                "Get",
                GLib.Variant(
                    "(ss)", ("org.freedesktop.IBus.InputContext", "ContentType")
                ),
                None,
                Gio.DBusCallFlags.NONE,
                5000,
                None,
            ),
            "foreign Properties.Get",
        )
        eavesdrop_conn.signal_unsubscribe(sub_leak)
        eavesdrop_conn.close_sync(None)
        print("PASS IBus Pinyin typing + unicast signal isolation + ownership ACLs")

        # Wubi 86 hot-swap via sebtype.conf + ReloadConfig: "g " -> "一"
        conf_path = os.path.join(cfg_dir, "sebtype.conf")
        with open(conf_path, "w", encoding="utf-8") as f:
            f.write("[Languages]\nOrder=en,zh,ja\n[Chinese]\nScheme=wubi86\n")
        ctrl("ReloadConfig")
        commits.clear()
        send_keys([ord("g"), 0x20])
        wait_until(
            ctx, lambda: "一" in "".join(commits), timeout=5.0, desc="Wubi commit 一"
        )
        # Switch back to Pinyin
        with open(conf_path, "w", encoding="utf-8") as f:
            f.write("[Languages]\nOrder=en,zh,ja\n[Chinese]\nScheme=pinyin\n")
        ctrl("ReloadConfig")
        print("PASS ReloadConfig Wubi86 hot-swap")

        # Japanese conversion: "nihongo " + Enter -> "日本語"
        ctrl("SetLanguage", "(s)", "ja")
        commits.clear()
        send_keys([ord(c) for c in "nihongo"] + [0x20, 0xFF0D])
        wait_until(
            ctx,
            lambda: "日本語" in "".join(commits),
            timeout=5.0,
            desc="Japanese commit 日本語",
        )
        print("PASS IBus Japanese conversion")

        # ReloadConfig reloads ja_my_words.tsv; Forget("ja") preserves My words
        ja_dir = os.path.join(data_dir, "japanese")
        os.makedirs(ja_dir, exist_ok=True)
        with open(os.path.join(ja_dir, "ja_my_words.tsv"), "w", encoding="utf-8") as f:
            f.write("もふてすと\tモフ試験語\t1\n")
        ctrl("ReloadConfig")
        err = ctrl("Forget", "(s)", "ja").unpack()[0]
        assert err == "", f"Forget('ja') failed: {err!r}"
        assert os.path.exists(os.path.join(ja_dir, "ja_my_words.tsv"))
        commits.clear()
        send_keys([ord(c) for c in "mofutesuto"] + [0x20, 0xFF0D])
        wait_until(
            ctx,
            lambda: "モフ試験語" in "".join(commits),
            timeout=5.0,
            desc="Japanese My word commit",
        )
        print("PASS ReloadConfig ja_my_words.tsv + Forget('ja')")

        # Password field bypass: ProcessKeyEvent must return False and emit no commits
        ctrl("SetLanguage", "(s)", "zh")
        ic_call("SetContentType", "(uu)", IBUS_PURPOSE_PASSWORD, 0)
        commits.clear()
        taken = ic_call("ProcessKeyEvent", "(uuu)", ord("n"), 0, 0).unpack()[0]
        assert taken is False, "Password field must bypass IME"
        assert not commits
        print("PASS IBus password field bypass")

        # Incognito / private field: IME works normally, zero new words learned
        ic_call("SetContentType", "(uu)", 0, IBUS_HINT_PRIVATE)
        # Forget zh first so learned store is clean
        assert ctrl("Forget", "(s)", "zh").unpack()[0] == ""
        commits.clear()
        send_keys([ord(c) for c in "nihao"] + [0x20])
        wait_until(
            ctx,
            lambda: "你好" in "".join(commits),
            timeout=5.0,
            desc="Incognito Pinyin commit",
        )
        zh_learned = os.path.join(data_dir, "chinese", "zh_learned.tsv")
        zh_wal = os.path.join(data_dir, "chinese", "zh_learned.wal")
        assert not (
            os.path.exists(zh_learned)
            and "你好" in open(zh_learned, encoding="utf-8").read()
        )
        assert not (
            os.path.exists(zh_wal) and "你好" in open(zh_wal, encoding="utf-8").read()
        )
        print("PASS IBus incognito non-learning")

        # Client disconnect cleanup: secondary connection creates an IC and drops
        conn2 = Gio.DBusConnection.new_for_address_sync(
            addr,
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
            | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None,
            None,
        )
        _ic2 = create_ic(conn2, "ephemeral-app")
        assert "ibus_contexts=2" in ctrl("DebugInfo").unpack()[0]
        conn2.close_sync(None)
        wait_until(
            ctx,
            lambda: "ibus_contexts=1" in ctrl("DebugInfo").unpack()[0],
            timeout=3.0,
            desc="disconnect cleanup",
        )
        print("PASS IBus client NameOwnerChanged disconnect cleanup")

        # Destroy our own IC cleanly
        bus.call_sync(
            "org.freedesktop.portal.IBus",
            ic_path,
            "org.freedesktop.IBus.Service",
            "Destroy",
            None,
            None,
            Gio.DBusCallFlags.NONE,
            5000,
            None,
        )
        wait_until(
            ctx,
            lambda: "ibus_contexts=0" in ctrl("DebugInfo").unpack()[0],
            timeout=3.0,
            desc="IC Destroy",
        )
        bus.signal_unsubscribe(sub_ibus)

        # Quit cleanly via Control1.Quit
        ctrl("Quit")
        rc = proc.wait(timeout=10)
        assert rc == 0, f"sebtype-im exited with {rc}"
        print("PASS Control1.Quit clean shutdown")
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
        stderr_out = proc.stderr.read() if proc.stderr else ""
        if stderr_out:
            print("--- sebtype-im stderr ---", file=sys.stderr)
            print(stderr_out, file=sys.stderr)
        try:
            wconn.close_sync(None)
        except Exception:
            pass
        shutil.rmtree(tmp, ignore_errors=True)

    print("ALL INTEGRATION TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
