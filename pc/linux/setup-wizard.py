#!/usr/bin/env python3
"""The setup wizard's window read and driven through AT-SPI (Slint's AccessKit tree), for test-upgrade.sh.

setup-wizard.py texts          the names in the "SebType Setup" window, one a line; nothing without one
setup-wizard.py click NAME     the default action of the first button named NAME; exit 1 without one
"""

import sys

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi


def wizard():
    desktop = Atspi.get_desktop(0)
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        for j in range(app.get_child_count() if app else 0):
            w = app.get_child_at_index(j)
            if w and w.get_name() == "SebType Setup":
                return w
    return None


def walk(node):
    yield node
    for i in range(node.get_child_count()):
        child = node.get_child_at_index(i)
        if child:
            yield from walk(child)


def main():
    w = wizard()
    if sys.argv[1] == "texts":
        for n in walk(w) if w else []:
            if n.get_name():
                print(n.get_name())
        return 0
    for n in walk(w) if w else []:
        if n.get_role() == Atspi.Role.PUSH_BUTTON and n.get_name() == sys.argv[2]:
            n.get_action_iface().do_action(0)
            return 0
    return 1


sys.exit(main())
