#!/usr/bin/env python3
"""Headless Xvfb + real libX11 end-to-end XIM integration test for sebtype-im (PR 3).

Runs under a private `dbus-run-session` + headless `Xvfb` and exercises a real C
libX11 client (`XOpenIM` / `XCreateIC` / `XGetICValues` / `XSetICValues` /
`XSetICFocus` / `XFilterEvent` / `Xutf8LookupString` / `Xutf8ResetIC`) against
a live `/usr/bin/sebtype-im` daemon:
  1. XIM_SERVERS registration (`@server=sebtype`) and `Control1.DebugInfo` reporting.
  2. Real libX11 handshake + `XNSpotLocation` + `WM_CLASS` per-app language memory.
  3. `Super+Space` language switch (`en -> zh`).
  4. Chinese Pinyin (`nihao `) -> `你好` via `XLookupChars` (`COMPOUND_TEXT` UTF-8).
  5. Bare `Shift_L` tap toggles Chinese Latin mode with balanced press+release (no stuck Shift).
  6. `Button1Mask + Shift_L` disarmed by `mod::NoTap`; game keys (`wasd`) pass through untouched.
  7. Japanese (`nihongo \n`) -> `日本語`.
  8. `Xutf8ResetIC` commits unfinished composition cleanly.
  9. Abrupt client disconnect (`_exit(0)`) cleans up `xim_clients` / `xim_ics` via `DestroyNotify`.
 10. Clean `Control1.Quit` removes `@server=sebtype` from root `XIM_SERVERS`.
"""

import os
import shutil
import subprocess
import sys
import tempfile
import time

from gi.repository import Gio, GLib

X11_CLIENT_C = r"""
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/keysym.h>

#include <locale.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/select.h>
#include <unistd.h>

static void die(const char *msg) {
  fprintf(stderr, "xim_x11_client FAIL: %s\n", msg);
  exit(1);
}

static void pump_events(Display *dpy, Window win, XIC ic, char *commit_buf, size_t commit_cap,
                        int *fwd_presses, int *fwd_releases, KeySym *last_fwd_sym, int wait_ms) {
  int fd = ConnectionNumber(dpy);
  for (;;) {
    XFlush(dpy);
    if (XPending(dpy) == 0) {
      if (wait_ms <= 0) break;
      fd_set fds;
      FD_ZERO(&fds);
      FD_SET(fd, &fds);
      struct timeval tv;
      tv.tv_sec = wait_ms / 1000;
      tv.tv_usec = (wait_ms % 1000) * 1000;
      int r = select(fd + 1, &fds, NULL, NULL, &tv);
      wait_ms = 0;
      if (r <= 0 || XPending(dpy) == 0) break;
    }
    XEvent ev;
    XNextEvent(dpy, &ev);
    if (XFilterEvent(&ev, None)) continue;

    if (ev.type == KeyPress) {
      if (ev.xkey.keycode == 0) {
        char buf[256];
        KeySym ks = NoSymbol;
        Status status = 0;
        int n = Xutf8LookupString(ic, &ev.xkey, buf, (int)sizeof(buf) - 1, &ks, &status);
        if (n > 0 && (status == XLookupChars || status == XLookupBoth)) {
          buf[n] = '\0';
          size_t cur = strlen(commit_buf);
          if (cur + (size_t)n < commit_cap) {
            memcpy(commit_buf + cur, buf, (size_t)n + 1);
          }
        }
      } else {
        if (fwd_presses) (*fwd_presses)++;
        if (last_fwd_sym) {
          KeySym ks = NoSymbol;
          char buf[64];
          Status st = 0;
          Xutf8LookupString(ic, &ev.xkey, buf, (int)sizeof(buf) - 1, &ks, &st);
          *last_fwd_sym = ks;
        }
      }
    } else if (ev.type == KeyRelease) {
      if (fwd_releases) (*fwd_releases)++;
    }
  }
  (void)win;
}

static void send_key(Display *dpy, Window root, Window win, XIC ic, KeySym sym, unsigned int state, int release,
                     char *commit_buf, size_t commit_cap, int *fwd_presses, int *fwd_releases, KeySym *last_fwd_sym) {
  KeyCode kc = XKeysymToKeycode(dpy, sym);
  if (kc == 0) die("XKeysymToKeycode returned 0");

  XNoOp(dpy);
  XSync(dpy, False);

  XEvent ev;
  memset(&ev, 0, sizeof(ev));
  ev.type = release ? KeyRelease : KeyPress;
  ev.xkey.display = dpy;
  ev.xkey.window = win;
  ev.xkey.root = root;
  ev.xkey.subwindow = None;
  ev.xkey.time = CurrentTime;
  ev.xkey.state = state;
  ev.xkey.keycode = kc;
  ev.xkey.same_screen = True;
  ev.xkey.serial = NextRequest(dpy);

  if (!XFilterEvent(&ev, win)) {
    if (!release) {
      if (fwd_presses) (*fwd_presses)++;
      if (last_fwd_sym) *last_fwd_sym = sym;
    } else {
      if (fwd_releases) (*fwd_releases)++;
    }
  }
  pump_events(dpy, win, ic, commit_buf, commit_cap, fwd_presses, fwd_releases, last_fwd_sym, 20);
}

static void type_ascii(Display *dpy, Window root, Window win, XIC ic, const char *s, char *commit_buf,
                       size_t commit_cap, int *fwd_presses, int *fwd_releases) {
  for (const char *p = s; *p; ++p) {
    KeySym ks = (KeySym)(unsigned char)(*p);
    if (*p == ' ') ks = XK_space;
    else if (*p == '\n') ks = XK_Return;
    send_key(dpy, root, win, ic, ks, 0, 0, commit_buf, commit_cap, fwd_presses, fwd_releases, NULL);
    send_key(dpy, root, win, ic, ks, 0, 1, commit_buf, commit_cap, fwd_presses, fwd_releases, NULL);
  }
}

static int check_root_has_sebtype(Display *dpy) {
  Atom xim_servers = XInternAtom(dpy, "XIM_SERVERS", True);
  Atom sebtype = XInternAtom(dpy, "@server=sebtype", True);
  if (xim_servers == None || sebtype == None) return 0;

  Atom actual_type = None;
  int actual_format = 0;
  unsigned long nitems = 0, bytes_after = 0;
  unsigned char *prop = NULL;
  if (XGetWindowProperty(dpy, DefaultRootWindow(dpy), xim_servers, 0, 1024, False, XA_ATOM, &actual_type,
                         &actual_format, &nitems, &bytes_after, &prop) != Success ||
      !prop) {
    return 0;
  }
  int found = 0;
  if (actual_type == XA_ATOM && actual_format == 32) {
    Atom *atoms = (Atom *)prop;
    for (unsigned long i = 0; i < nitems; ++i) {
      if (atoms[i] == sebtype) {
        found = 1;
        break;
      }
    }
  }
  XFree(prop);
  return found;
}

int main(int argc, char **argv) {
  const char *mode = (argc >= 2) ? argv[1] : "full";
  if (!setlocale(LC_ALL, "")) die("setlocale failed");

  Display *dpy = XOpenDisplay(NULL);
  if (!dpy) die("XOpenDisplay failed");

  if (strcmp(mode, "check-servers") == 0) {
    int has = check_root_has_sebtype(dpy);
    XCloseDisplay(dpy);
    printf("%d\n", has);
    return 0;
  }

  if (!XSupportsLocale()) die("XSupportsLocale false");
  if (!XSetLocaleModifiers("@im=sebtype")) die("XSetLocaleModifiers failed");

  XIM im = XOpenIM(dpy, NULL, NULL, NULL);
  if (!im) die("XOpenIM failed");

  XIMStyles *styles = NULL;
  if (XGetIMValues(im, XNQueryInputStyle, &styles, NULL) != NULL || !styles || styles->count_styles == 0) {
    die("XGetIMValues(XNQueryInputStyle) failed");
  }
  int has_pos = 0;
  for (unsigned short i = 0; i < styles->count_styles; ++i) {
    if (styles->supported_styles[i] == (XIMPreeditPosition | XIMStatusNothing)) has_pos = 1;
  }
  XFree(styles);
  if (!has_pos) die("XIMPreeditPosition|XIMStatusNothing not advertised");

  Window root = DefaultRootWindow(dpy);
  Window chatWin = XCreateSimpleWindow(dpy, root, 40, 40, 400, 300, 0, 0, 0);
  XClassHint ch = {(char *)"xim-chat", (char *)"XimChatApp"};
  XSetClassHint(dpy, chatWin, &ch);
  XMapWindow(dpy, chatWin);
  XSync(dpy, False);

  char **missing = NULL;
  int nmissing = 0;
  char *defstr = NULL;
  XFontSet fontset = XCreateFontSet(dpy, "fixed", &missing, &nmissing, &defstr);
  if (missing) XFreeStringList(missing);
  if (!fontset) die("XCreateFontSet failed");

  XPoint spot = {50, 80};
  XVaNestedList preedit = XVaCreateNestedList(0, XNSpotLocation, &spot, XNFontSet, fontset, NULL);
  XIC chatIc = XCreateIC(im, XNInputStyle, XIMPreeditPosition | XIMStatusNothing, XNClientWindow, chatWin,
                         XNFocusWindow, chatWin, XNPreeditAttributes, preedit, NULL);
  XFree(preedit);
  if (!chatIc) die("XCreateIC(chatIc) failed");

  if (strcmp(mode, "abrupt-exit") == 0) {
    unsigned long fe = 0;
    XGetICValues(chatIc, XNFilterEvents, &fe, NULL);
    XSetICFocus(chatIc);
    XSync(dpy, False);
    printf("READY\n");
    fflush(stdout);
    usleep(300000);
    _exit(0);  // Deliberately exit without XDestroyIC/XCloseIM
  }

  unsigned long filter_mask = 0;
  if (XGetICValues(chatIc, XNFilterEvents, &filter_mask, NULL) != NULL) die("XGetICValues(XNFilterEvents) failed");
  if ((filter_mask & (KeyPressMask | KeyReleaseMask)) != (KeyPressMask | KeyReleaseMask)) {
    die("XNFilterEvents missing KeyPressMask|KeyReleaseMask");
  }

  // Pump XIM_SET_EVENT_MASK queued right after XIM_CREATE_IC_REPLY.
  char commit_buf[1024] = {0};
  pump_events(dpy, chatWin, chatIc, commit_buf, sizeof(commit_buf), NULL, NULL, NULL, 30);

  XSetICFocus(chatIc);
  XSync(dpy, False);

  // 1. Update XNSpotLocation via XSetICValues.
  spot.x = 120;
  spot.y = 140;
  preedit = XVaCreateNestedList(0, XNSpotLocation, &spot, NULL);
  if (XSetICValues(chatIc, XNPreeditAttributes, preedit, NULL) != NULL) die("XSetICValues(XNSpotLocation) failed");
  XFree(preedit);

  // 2. Super+Space switches language from en -> zh.
  int fwd_p = 0, fwd_r = 0;
  send_key(dpy, root, chatWin, chatIc, XK_space, Mod4Mask, 0, commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r, NULL);
  send_key(dpy, root, chatWin, chatIc, XK_space, Mod4Mask, 1, commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r, NULL);
  if (fwd_p != 0 || fwd_r != 0) die("Super+Space should be swallowed completely");

  // 3. Chinese Pinyin: "nihao " -> "你好"
  commit_buf[0] = '\0';
  type_ascii(dpy, root, chatWin, chatIc, "nihao ", commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r);
  pump_events(dpy, chatWin, chatIc, commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r, NULL, 80);
  if (strstr(commit_buf, "\xe4\xbd\xa0\xe5\xa5\xbd") == NULL) {
    fprintf(stderr, "expected 你好, got '%s'\n", commit_buf);
    die("Chinese Pinyin commit mismatch");
  }
  printf("PASS_PINYIN\n");

  // 4. Button1Mask + Shift_L must NOT toggle Latin mode (mod::NoTap).
  fwd_p = fwd_r = 0;
  send_key(dpy, root, chatWin, chatIc, XK_Shift_L, Button1Mask, 0, commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r, NULL);
  send_key(dpy, root, chatWin, chatIc, XK_Shift_L, Button1Mask | ShiftMask, 1, commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r, NULL);
  // Still in Chinese: typing "ni " must commit a Chinese character, not raw "ni ".
  commit_buf[0] = '\0';
  fwd_p = fwd_r = 0;
  type_ascii(dpy, root, chatWin, chatIc, "ni ", commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r);
  pump_events(dpy, chatWin, chatIc, commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r, NULL, 80);
  if (fwd_p != 0 || strlen(commit_buf) == 0) die("Button1Mask+Shift_L unexpectedly toggled Latin mode");
  printf("PASS_BUTTON_NOTAP\n");

  // 5. Bare Shift_L tap toggles Latin mode AND balances press/release (no stuck Shift).
  fwd_p = fwd_r = 0;
  send_key(dpy, root, chatWin, chatIc, XK_Shift_L, 0, 0, commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r, NULL);
  send_key(dpy, root, chatWin, chatIc, XK_Shift_L, ShiftMask, 1, commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r, NULL);
  if (fwd_p != 1 || fwd_r != 1) {
    fprintf(stderr, "bare Shift_L press/release fwd_p=%d fwd_r=%d\n", fwd_p, fwd_r);
    die("bare Shift_L release was not balanced");
  }
  // Now in Shift-English: 'a' passes through to client!
  fwd_p = fwd_r = 0;
  type_ascii(dpy, root, chatWin, chatIc, "a", commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r);
  if (fwd_p != 1 || fwd_r != 1) die("Shift-English did not pass 'a' through");
  // Tap Shift_L again to return to Chinese.
  send_key(dpy, root, chatWin, chatIc, XK_Shift_L, 0, 0, commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r, NULL);
  send_key(dpy, root, chatWin, chatIc, XK_Shift_L, ShiftMask, 1, commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r, NULL);
  printf("PASS_SHIFT_TAP\n");

  // 6. Xutf8ResetIC commits unfinished Chinese composition cleanly.
  fwd_p = fwd_r = 0;
  type_ascii(dpy, root, chatWin, chatIc, "ni", commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r);
  char *reset_str = Xutf8ResetIC(chatIc);
  if (!reset_str || strcmp(reset_str, "ni") != 0) {
    fprintf(stderr, "Xutf8ResetIC returned '%s'\n", reset_str ? reset_str : "(null)");
    die("Xutf8ResetIC mismatch");
  }
  XFree(reset_str);
  printf("PASS_RESET_IC\n");

  // 7. Per-app language memory: Game window (WM_CLASS=XimGameApp) starts in English, passes WASD untouched.
  Window gameWin = XCreateSimpleWindow(dpy, root, 100, 100, 400, 300, 0, 0, 0);
  XClassHint gh = {(char *)"xim-game", (char *)"XimGameApp"};
  XSetClassHint(dpy, gameWin, &gh);
  XMapWindow(dpy, gameWin);
  XSync(dpy, False);
  XIC gameIc = XCreateIC(im, XNInputStyle, XIMPreeditNothing | XIMStatusNothing, XNClientWindow, gameWin,
                         XNFocusWindow, gameWin, NULL);
  if (!gameIc) die("XCreateIC(gameIc) failed");
  XGetICValues(gameIc, XNFilterEvents, &filter_mask, NULL);
  pump_events(dpy, gameWin, gameIc, commit_buf, sizeof(commit_buf), NULL, NULL, NULL, 30);

  XUnsetICFocus(chatIc);
  XSetICFocus(gameIc);
  XSync(dpy, False);

  fwd_p = fwd_r = 0;
  type_ascii(dpy, root, gameWin, gameIc, "wasd", commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r);
  if (fwd_p != 4 || fwd_r != 4) {
    fprintf(stderr, "game keys fwd_p=%d fwd_r=%d\n", fwd_p, fwd_r);
    die("Game keys WASD were not forwarded untouched");
  }
  printf("PASS_GAME_KEYS_AND_PER_APP\n");

  // 8. Switch focus back to chatIc -> restored Chinese; signal parent to switch to Japanese, then type "nihongo \n".
  XUnsetICFocus(gameIc);
  XSetICFocus(chatIc);
  XSync(dpy, False);
  printf("READY_FOR_JA\n");
  fflush(stdout);

  char line[64];
  if (!fgets(line, sizeof(line), stdin)) die("parent closed stdin before JA step");

  commit_buf[0] = '\0';
  fwd_p = fwd_r = 0;
  type_ascii(dpy, root, chatWin, chatIc, "nihongo \n", commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r);
  pump_events(dpy, chatWin, chatIc, commit_buf, sizeof(commit_buf), &fwd_p, &fwd_r, NULL, 80);
  if (strstr(commit_buf, "\xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e") == NULL) {
    fprintf(stderr, "expected 日本語, got '%s'\n", commit_buf);
    die("Japanese commit mismatch");
  }
  printf("PASS_JAPANESE\n");

  XDestroyIC(gameIc);
  XDestroyIC(chatIc);
  XFreeFontSet(dpy, fontset);
  XCloseIM(im);
  XDestroyWindow(dpy, gameWin);
  XDestroyWindow(dpy, chatWin);
  XCloseDisplay(dpy);
  return 0;
}
"""


def wait_until(ctx, pred, timeout=5.0, desc="condition"):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if pred():
            return
        if not ctx.iteration(False):
            time.sleep(0.01)
    raise AssertionError(f"Timed out waiting for {desc}")


def pick_free_display():
    for num in range(91, 199):
        sock_path = f"/tmp/.X11-unix/X{num}"
        lock_path = f"/tmp/.X{num}-lock"
        if not os.path.exists(sock_path) and not os.path.exists(lock_path):
            return f":{num}", sock_path
    raise RuntimeError("No free X11 display number found")


def main():
    if len(sys.argv) < 3:
        print(f"usage: {sys.argv[0]} <sebtype-im-binary> <repo-root>", file=sys.stderr)
        return 2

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

    tmp = tempfile.mkdtemp(prefix="sebtype-xim-xvfb-")
    cfg_dir = os.path.join(tmp, "config")
    data_dir = os.path.join(tmp, "data")
    assets_dir = os.path.join(tmp, "share", "sebtype")
    os.makedirs(cfg_dir, exist_ok=True)
    os.makedirs(data_dir, exist_ok=True)
    os.makedirs(assets_dir, exist_ok=True)

    for src, name in [
        (os.path.join(repo_root, "data/chinese/zh.dict"), "zh.dict"),
        (os.path.join(repo_root, "data/wubi/wb86.dict"), "wb86.dict"),
        (os.path.join(repo_root, "data/japanese/ja.dict"), "ja.dict"),
        (os.path.join(repo_root, "engines/sebtype-lm/chinese.gguf"), "chinese.gguf"),
        (os.path.join(repo_root, "engines/sebtype-lm/japanese.gguf"), "japanese.gguf"),
        (os.path.join(repo_root, "pc/icons"), "tray"),
        (os.path.join(repo_root, "windows/data/sebtype-logo.png"), "picnic-pig.png"),
    ]:
        os.symlink(src, os.path.join(assets_dir, name))

    # Compile real libX11 XIM client helper
    client_src = os.path.join(tmp, "xim_x11_client.c")
    client_bin = os.path.join(tmp, "xim_x11_client")
    with open(client_src, "w", encoding="utf-8") as f:
        f.write(X11_CLIENT_C)
    subprocess.check_call(
        ["gcc", "-O2", "-Wall", "-Wextra", client_src, "-o", client_bin, "-lX11"]
    )

    display, x11_sock = pick_free_display()
    xvfb = subprocess.Popen(
        ["Xvfb", display, "-screen", "0", "1280x720x24", "-nolisten", "tcp"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
    )
    daemon = None
    try:
        end = time.monotonic() + 5.0
        while time.monotonic() < end:
            if os.path.exists(x11_sock):
                break
            if xvfb.poll() is not None:
                raise RuntimeError(f"Xvfb exited early: {xvfb.stderr.read()}")
            time.sleep(0.05)
        if not os.path.exists(x11_sock):
            raise RuntimeError(f"Timed out waiting for Xvfb socket {x11_sock}")

        env = os.environ.copy()
        env["DISPLAY"] = display
        env["XMODIFIERS"] = "@im=sebtype"
        env["LC_ALL"] = "C.UTF-8"
        env["LANG"] = "C.UTF-8"
        env["XDG_DATA_DIRS"] = os.path.join(tmp, "share") + ":/usr/share"
        env.pop("WAYLAND_DISPLAY", None)
        env.pop("WAYLAND_SOCKET", None)

        daemon = subprocess.Popen(
            [daemon_bin, "--config-dir", cfg_dir, "--data-dir", data_dir],
            env=env,
            stderr=subprocess.PIPE,
            text=True,
        )

        ctx = GLib.MainContext.default()
        bus = Gio.bus_get_sync(Gio.BusType.SESSION)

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

        wait_until(ctx, lambda: has_name("dev.sebb.SebType"), desc="dev.sebb.SebType")
        wait_until(
            ctx,
            lambda: "xim_server=active" in ctrl("DebugInfo").unpack()[0],
            desc="xim_server=active in DebugInfo",
        )
        has_srv = subprocess.check_output(
            [client_bin, "check-servers"], env=env, text=True
        ).strip()
        assert has_srv == "1", (
            f"expected @server=sebtype in XIM_SERVERS, got {has_srv!r}"
        )
        print("PASS XIM_SERVERS registration + DebugInfo")

        # Run full interactive libX11 test client
        cli = subprocess.Popen(
            [client_bin, "full"],
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        seen = []
        assert cli.stdout is not None and cli.stdin is not None
        while True:
            line = cli.stdout.readline()
            if not line:
                break
            line = line.strip()
            seen.append(line)
            if line == "READY_FOR_JA":
                assert ctrl("State").unpack()[0] == "zh", (
                    f"expected restored zh on chatIc, got {ctrl('State').unpack()}"
                )
                ctrl("SetLanguage", "(s)", "ja")
                cli.stdin.write("go\n")
                cli.stdin.flush()
        rc = cli.wait(timeout=15)
        err = cli.stderr.read() if cli.stderr else ""
        assert rc == 0, f"xim_x11_client exited {rc}\nstdout={seen}\nstderr={err}"
        for marker in [
            "PASS_PINYIN",
            "PASS_BUTTON_NOTAP",
            "PASS_SHIFT_TAP",
            "PASS_RESET_IC",
            "PASS_GAME_KEYS_AND_PER_APP",
            "PASS_JAPANESE",
        ]:
            assert marker in seen, f"missing {marker} in {seen}"
        print(
            "PASS real libX11 XIM typing (Pinyin, ButtonMask NoTap, Shift tap, ResetIC, Game WASD, Per-App, Japanese)"
        )

        wait_until(
            ctx,
            lambda: (
                "xim_clients=0" in ctrl("DebugInfo").unpack()[0]
                and "xim_ics=0" in ctrl("DebugInfo").unpack()[0]
            ),
            desc="clean disconnect zero clients/ics",
        )

        # Abrupt client exit without XDestroyIC / XCloseIM -> DestroyNotify cleanup
        abrupt = subprocess.Popen(
            [client_bin, "abrupt-exit"],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        assert abrupt.stdout is not None
        ready_line = abrupt.stdout.readline().strip()
        assert ready_line == "READY", (
            f"abrupt client failed: {ready_line!r} {abrupt.stderr.read()}"
        )
        dbg_mid = ctrl("DebugInfo").unpack()[0]
        assert "xim_clients=1" in dbg_mid and "xim_ics=1" in dbg_mid, dbg_mid
        assert abrupt.wait(timeout=5) == 0
        wait_until(
            ctx,
            lambda: (
                "xim_clients=0" in ctrl("DebugInfo").unpack()[0]
                and "xim_ics=0" in ctrl("DebugInfo").unpack()[0]
            ),
            timeout=5.0,
            desc="abrupt client DestroyNotify cleanup",
        )
        print("PASS abrupt client disconnect DestroyNotify cleanup")

        # XWayland/Xvfb crash & restart resilience: daemon stays alive, enters reconnecting, and reconnects cleanly
        xvfb.terminate()
        xvfb.wait(timeout=5)
        wait_until(
            ctx,
            lambda: "xim_server=reconnecting" in ctrl("DebugInfo").unpack()[0],
            timeout=5.0,
            desc="xim_server=reconnecting after Xvfb crash",
        )
        xvfb = subprocess.Popen(
            ["Xvfb", display, "-screen", "0", "1280x720x24", "-nolisten", "tcp"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        end = time.monotonic() + 5.0
        while time.monotonic() < end and not os.path.exists(x11_sock):
            time.sleep(0.05)
        wait_until(
            ctx,
            lambda: (
                "xim_server=active" in ctrl("DebugInfo").unpack()[0]
                and "popup_x11=true" in ctrl("DebugInfo").unpack()[0]
            ),
            timeout=8.0,
            desc="xim_server + X11Popup reconnect after Xvfb restart",
        )
        has_srv_reconn = subprocess.check_output(
            [client_bin, "check-servers"], env=env, text=True
        ).strip()
        assert has_srv_reconn == "1", (
            f"expected @server=sebtype re-registered after Xvfb restart, got {has_srv_reconn!r}"
        )
        print(
            "PASS XWayland/Xvfb disconnect & reconnect resilience (XimServer + X11Popup)"
        )

        # Clean Quit removes @server=sebtype from root XIM_SERVERS
        ctrl("Quit")
        assert daemon.wait(timeout=10) == 0
        daemon = None
        has_srv_after = subprocess.check_output(
            [client_bin, "check-servers"], env=env, text=True
        ).strip()
        assert has_srv_after == "0", (
            f"expected @server=sebtype removed from XIM_SERVERS on Quit, got {has_srv_after!r}"
        )
        print("PASS Control1.Quit removes @server=sebtype from XIM_SERVERS")
    finally:
        if daemon is not None and daemon.poll() is None:
            daemon.terminate()
            try:
                daemon.wait(timeout=5)
            except subprocess.TimeoutExpired:
                daemon.kill()
        if daemon is not None and daemon.stderr:
            d_err = daemon.stderr.read()
            if d_err:
                print("--- sebtype-im stderr ---", file=sys.stderr)
                print(d_err, file=sys.stderr)
        if xvfb.poll() is None:
            xvfb.terminate()
            try:
                xvfb.wait(timeout=5)
            except subprocess.TimeoutExpired:
                xvfb.kill()
        shutil.rmtree(tmp, ignore_errors=True)

    print("ALL XIM XVFB LIBX11 TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
