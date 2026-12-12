# SebType on Linux (KDE Plasma, Wayland)

On Linux, SebType is a standalone 100% Apache-2.0 input daemon (`/usr/bin/sebtype-im`, `linux/`, #789) over
SebType's core (`core/`), which hosts SebType's own zero-GPL Chinese engines (Pinyin `zh.dict` + `chinese.sblm`, #564;
optional Wubi 86 `wb86.dict`, #738), SebType's own zero-GPL Japanese Kana-Kanji engine (`ja.dict` + `japanese.sblm`, #565)
and plain English, and switches between them itself. It speaks Wayland `zwp_input_method_v1` directly to KWin,
`org.freedesktop.portal.IBus` for XWayland/Flatpak/Qt apps, and XIM (`@im=sebtype`) for Steam, WINE/Proton, Java,
and Xlib/SDL games, drawing its own Cairo/Pango Picnic & System candidate window and StatusNotifierItem tray icon.
`setup-ime.sh` sets it up so that it works in every app on a KDE Plasma Wayland session, XWayland apps included,
with nothing set by hand. It targets Fedora-family systems (Nobara, Fedora).

Download `SebType-setup-<version>-linux-x86_64.sh` from the
[latest release](https://github.com/S-Sebb/SebType/releases/latest) and run:

```sh
sh SebType-setup-<version>-linux-x86_64.sh
```

From a checkout of this repository, you can also build and set it up directly:

```sh
pc/linux/setup-ime.sh --dry-run   # print what would change, change nothing
pc/linux/setup-ime.sh             # apply; safe to rerun
```

It changes only this account's config. It uses sudo only to install the `sebtype` RPM, and only after
asking. Files it replaces are backed up to `~/.local/share/sebtype/backup/<time>/` first.

A release carries one self-extracting installer (`SebType-setup-<version>-linux-x86_64.sh`), built by CI
(`.github/workflows/linux-rpm.yml`, #421, #427, #435) with `linux/build-installer.sh`: it packs the `sebtype`
RPM (with `/usr/bin/sebtype-im`, `dev.sebb.SebType.desktop`, `zh.dict`, `wb86.dict`, `ja.dict`, `chinese.sblm`,
`japanese.sblm`, and `sebtype-configurator`) with its SHA-256 manifest. In a graphical session
(unless `--no-gui` is passed) it launches the Picnic-themed GUI setup wizard (`sebtype-configurator --setup`),
falling back to terminal mode when headless or if the GUI cannot start. Besides the daemon,
`sebtype` holds what the per-account steps copy from: the Configurator and
setup itself, as `sebtype-setup` (in `/usr/libexec/sebtype`). Run that way, setup builds nothing and installs
no packages; it does this account's steps with the release's files. Running the installer elevates once
(`sudo` or `pkexec`) to run `--install-rpms-only` (which verifies the embedded RPM and installs `sebtype`, and
puts Fedora's librime packages back where SebType 0.2.0 or older had replaced them with its build, #527), then
runs `sebtype-setup` as your user.

Nothing is left to do by hand in the usual case: setup configures KWin's Virtual Keyboard to
`/usr/share/applications/dev.sebb.SebType.desktop` and restarts `sebtype-im` under KWin itself whenever the binary
was upgraded, so typing works at once, with no login (#442, #445). The wizard's last page then checks the real
state, again every two seconds while it shows, and is "SebType is ready!" only when every check passes. Each
check that fails is a step with a button that does it:

| Check | Fails when | Button |
|---|---|---|
| SebType's input method is on in every app | `dev.sebb.SebType` is not active on the session bus, KWin's `InputMethod` is not `dev.sebb.SebType.desktop`, or a `sebtype-im` KWin didn't start runs (Wayland apps reach only KWin's) | Turn on: stops any stray `sebtype-im` and runs `sebtype-setup` again |
| A global IM module (shown only when one is found) | A `*_IM_MODULE` line in the files setup warns about (below) | Turn off: comments the line out (`# Turned off by SebType Setup (#445): …`) in a file of the person's own; Open file for a system file, in the person's editor |
| A new login (shown only when needed) | Plasma's session (`plasmashell`'s environment, which the apps it starts get) lacks `XMODIFIERS=@im=sebtype` or has a global IM module: XWayland apps such as Steam and WINE don't get SebType until a login | Log out: Plasma's own Log out dialog |

A step done stays on the page, ticked.

`linux/test-rpms.sh <installer>` installs a release's installer that way in a fresh Fedora container and checks it.

## Removing SebType

Undo setup's changes first, while SebType is still installed, then remove it:

```sh
sebtype-setup --undo-all
sudo dnf remove sebtype
```

`--undo-all` restores KWin's `[Wayland] InputMethod` to whatever it was before SebType (saved in
`~/.local/share/sebtype/backup/kwin-im.txt`, or empty if none was set), removes
`~/.config/environment.d/90-sebtype-im.conf`, removes SebType Configurator's desktop entry and systemd timers,
restores any legacy 0.2.0 `librime` packages (`--undo-librime`), and archives `~/.local/share/sebtype/backup/`
to `backup-until-<time>`. User dictionaries and learned words in `~/.local/share/sebtype/{chinese,japanese}`
and `~/.config/sebtype/sebtype.conf` stay untouched.

## What it does, and why

| Step | Change | Fixes |
|---|---|---|
| SebType daemon | Installs the `sebtype` RPM (`linux/build.sh`: `/usr/bin/sebtype-im`, `dev.sebb.SebType.desktop`, dictionaries, models, Configurator), after asking, with sudo | English, 中文 and 日本語 in one standalone Linux input daemon with zero external IM framework dependencies (#789). See [SebType's input daemon](#sebtypes-input-daemon) |
| SebType 0.2.0's librime | Where SebType 0.2.0 or older replaced Fedora's `librime` packages with its build, puts Fedora's back with `dnf distro-sync`, after asking, with sudo (`--undo-librime` does the same) | Restores stock Fedora `librime` packages if any other app uses them (#527) |
| KWin input method | `kwinrc` `[Wayland] InputMethod` = `/usr/share/applications/dev.sebb.SebType.desktop` (System Settings → Keyboard → Virtual Keyboard) | Every native Wayland app (GTK, Qt, Electron) through `zwp_input_method_v1` / `text-input-v3`, with no environment variables. Setup triggers KWin to start or restart `sebtype-im` immediately |
| XWayland | `XMODIFIERS=@im=sebtype` in `~/.config/environment.d/90-sebtype-im.conf` | XIM apps on XWayland: Steam, WINE/Proton, Java, Xlib/SDL games |
| Global IM modules | Warns about any global `*_IM_MODULE` (`/etc/environment`, `environment.d`, Plasma env scripts, shell profiles) and doesn't edit it | A global `GTK_IM_MODULE`/`QT_IM_MODULE` overrides Wayland text-input and can break native Wayland input |
| Dead Flatpak overrides | Removes `~/.local/share/flatpak/overrides/com.qq.QQ` and `com.tencent.WeChat` when those Flatpaks aren't installed | Leftovers of older QQ/WeChat input fixes |
| WeChat | `env QT_IM_MODULE=ibus IBUS_USE_PORTAL=1` in the user's WeChat launcher | WeChat bundles its own Qt on X11 and routes through `sebtype-im`'s `org.freedesktop.portal.IBus` frontend |
| Alt+\` in Plasma | Removes Alt+\` from KWin's "Walk Through Windows of Current Application", which keeps Meta+\` | Plasma would otherwise take Alt+\` before SebType sees it |
| Tray icons | Installed by the RPM as `sebtype-<state>` in `/usr/share/icons/hicolor` and `/usr/share/sebtype/tray`, rendered directly by `sebtype-im`'s `StatusNotifierItem` service | The tray shows SebType's keycaps in every state, whatever icon theme is active |
| Legacy 0.4.x upgrade | One-time migration via `sebtype-configurator --migrate` (Chinese `~/.local/share/fcitx5/rime`, Japanese `~/.config/mozc`, candidate UI `~/.config/fcitx5/conf/classicui.conf` → `~/.config/sebtype/sebtype.conf [Candidates]`) and removal of SebType's old 0.4.x addon/theme shims | Seamless upgrade from SebType 0.4.x without losing learned words, My words, or candidate window preferences |
| SebType Configurator | Installed with the `sebtype` RPM (or built locally from `pc/configurator` in a checkout) with app-menu entry **SebType Configurator** (`sebtype-configurator.desktop`) and the daily update timer (`sebtype-update.timer`) | SebType's settings app: see [SebType Configurator](#sebtype-configurator) |

To bring back Alt+\` for the KWin action, use System Settings → Shortcuts.

### Tray icons

| State | Icon | SebType's daemon asks for |
|---|---|---|
| English (US layout) | EN | `sebtype-en` |
| Chinese | 中 | `sebtype-zh` |
| Chinese, English mode | a | `sebtype-zh-a` |
| Chinese, English mode with Caps Lock | A | `sebtype-zh-caps` |
| Japanese hiragana, and Japanese in the tray menu | あ | `sebtype-hira` |
| Japanese katakana | ア | `sebtype-kata` |
| Japanese, English mode | a | `sebtype-ja-a` |
| Japanese, English mode with Caps Lock | A | `sebtype-ja-caps` |

SebType's names are its own, so any icon theme leaves them to hicolor, and the tray shows SebType's
keycaps whatever theme is active. hicolor has no 20 px size, so Linux uses the 16, 22, 24 and 32 px
drawings and the scalable one; the 20 px drawings are for Windows.

### SebType Configurator

SebType's settings app (`pc/configurator`, Rust with Slint), the PC counterpart of the phone's settings
with the same groups and wording: Languages (which languages are on and their order in the tray menu;
Super+Space toggles the first one and the last other one; Chinese's 简/繁 start, punctuation, emoji,
fuzzy pinyin, Wubi 86, and own words; Japanese's half-width space and own words), Keyboard (candidates
per page, row or column, text size, 中文's pinyin in a row over the candidates or in the text, #447;
the shortcuts), Theme (the candidate window in SebType's Picnic look, one flat rectangle with round
corners and a tan shadow and its pig at the start as on Windows, #461, #695, or the system's), Privacy
(learning, and forgetting what 中文 or 日本語 learned), Sync & backup (sync with your own server,
[sync-server/README.md](../../sync-server/README.md); export and import of the settings and own words)
and About. It shows them in English, 中文 or 日本語, following the system language (`LANGUAGE`,
`LC_ALL`, `LC_MESSAGES`, `LANG`; Windows' display language), English for any other (#118): the English
is in `ui/*.slint` inside `@tr`, and `lang/{zh,ja}/LC_MESSAGES/sebtype-configurator.po` are built into
the program. It writes SebType's own files (`~/.config/sebtype/sebtype.conf`,
`~/.local/share/sebtype/chinese/zh_my_words.tsv`, `~/.local/share/sebtype/japanese/ja_my_words.tsv`)
and talks to a running `sebtype-im` over D-Bus (`dev.sebb.SebType`, `/dev/sebb/SebType`,
`dev.sebb.SebType.Control1`) via `zbus`, so changes take effect on the next key.

**Updates (#422).** Setup schedules `sebtype-configurator --check-updates` once a day with a systemd user
timer (`sebtype-update.timer`, at the next login after a missed day). It asks GitHub for SebType's latest
release (`releases/latest`; tags `v<MAJOR.MINOR.PATCH>` only) and compares it with the newer of the
Configurator's version (`VERSION`) and the installed `sebtype` package's. A newer release shows a
notification once; clicking it opens the Configurator's About page. There, Update… downloads
`SebType-setup-<version>-linux-x86_64.sh` (#427) from the release's download address into a new folder
only this account can use (`$XDG_RUNTIME_DIR/sebtype-updates`), checking GitHub's size and SHA-256
(the asset's `digest`; a release without one installs nothing). One admin prompt (`pkexec`) then runs,
as root, a script that copies the installer into a new folder only root can write, checks its SHA-256
there again and runs `/bin/sh "$copy" --install-rpms-only`, so a file changed after the check isn't run.
Then `sebtype-setup </dev/null` does this account's part, without a prompt, and restarts `sebtype-im`
under KWin, so the new input daemon runs at once (#445). The Configurator's own window is the old one
until it is reopened. About's "Check for updates automatically" turns the daily check off, Check now
checks at once.

To undo: `pc/linux/setup-ime.sh --undo-configurator`. It removes the app, its entry and its daily update
check. Settings made with it stay.

`pc/configurator/test.sh` checks it without touching the session: unit tests, that every string the
window shows has its 中文 and 日本語, every screen opened in each of the three languages in a nested
virtual KWin (screenshots in `~/scratch/SebType/<issue>/configurator-shots`), a private `sebtype-im`
taking the languages and Chinese settings the app writes, the daily update check against a release
served on this PC with a fake notification server (`test-update.py`, run with the test build
`sebtype-configurator-update-test`, the only one that takes `SEBTYPE_UPDATE_URL`), and
`test-setup-ime.sh`.

### The tray menu

Every language's tray menu has the same pattern (#117): English · 中文 · 日本語, then at most one switch
for the active language with its key, followed by SebType Configurator and Quit.

| Language | Switch | Key |
|---|---|---|
| English | none | |
| 中文 | 简 → 繁 (繁 → 简 while traditional) | Ctrl+Shift+F |
| 日本語 | あ → ア (ア → あ while katakana) | Alt+\` |

### SebType's input daemon

`linux/` builds `/usr/bin/sebtype-im`, a standalone Apache-2.0 Linux input daemon over SebType's core
(`core/`, the same on every platform, #190, #789):
- **Event loop & D-Bus (`sd-event` / `sd-bus`):** Single-threaded `sd-event` loop hosting
  `dev.sebb.SebType.Control1`, `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` tray, and
  `org.freedesktop.portal.IBus` (`IbusPortal`).
- **Wayland IM (`wayland_im.cpp`):** Direct `zwp_input_method_v1` / `zwp_input_method_context_v1` client
  launched by KWin via `/usr/share/applications/dev.sebb.SebType.desktop` (`X-KDE-Wayland-VirtualKeyboard=true`)
  plus `org_kde_plasma_window_management` for per-app language memory (#665).
- **XIM server (`xim_server.cpp`):** Self-owned XCB XIM protocol server (`@im=sebtype`) for XWayland
  Xlib/SDL/WINE/Java/Steam clients.
- **Candidate popup (`wayland_popup.cpp` / `x11_popup.cpp` / `cairo_renderer.cpp`):** Pure Cairo/Pango
  rendering of SebType's Picnic theme (with `/usr/share/sebtype/picnic-pig.png`) and System theme, using
  `zwp_input_panel_surface_v1` (`overlay_panel`) on Wayland and override-redirect X11 windows for XIM/IBus,
  configured via `~/.config/sebtype/sebtype.conf [Candidates]`.
- **Engines & user data:** Hosts SebType's zero-GPL Pinyin/Wubi 86 engines (`zh.dict`, `wb86.dict`,
  `chinese.sblm`) and Japanese Kana-Kanji engine (`ja.dict`, `japanese.sblm`) in-process. Chinese learned
  words live in `~/.local/share/sebtype/chinese` (migrated once from `~/.local/share/fcitx5/rime`), and
  Japanese learned words live in `~/.local/share/sebtype/japanese` (migrated once from `~/.config/mozc`).

`linux/build.sh` builds the `sebtype` RPM in a pinned Fedora container (`linux/versions.sh`), packaging
`/usr/bin/sebtype-im`, `dev.sebb.SebType.desktop`, `picnic-pig.png`, `sebtype-configurator`, `zh.dict`,
`wb86.dict`, `ja.dict`, `chinese.sblm`, and `japanese.sblm`, and runs all CTest suites in `%check`.
Component and Rust caches stay in `~/scratch/SebType/cache/mozc/work`, so a rebuild compiles only what
changed.

`sebtype-rt` is linked statically into `sebtype-im` with zero external ML dependencies, so `sebtype` does not break on Fedora release upgrades
when shared library sonames change. The package depends only on stable core OS/Wayland/XCB/Cairo/Pango/systemd
libraries (`linux/test-rpms.sh` verifies zero external IM framework dependencies, zero LGPL-2.1 license files,
zero librime/Mozc/Protobuf/GPL-3.0 code, and `stable-sonames`).

### Tests

- `pc/linux/test-setup-ime.sh`: checks `setup-ime.sh` (ShellCheck, read-only dry-run, fresh-apply,
  idempotency, 0.4.x upgrade migration, deleted-exe KWin restart, old icon theme cleanup, undo-configurator,
  undo-all, plus private `sebtype-im` D-Bus/IBus/SNI end-to-end checks when run against an extracted RPM).
- `linux/test/daemon_integration_test.py`: headless end-to-end integration test of `sebtype-im` (`Control1`,
  `IBus` portal typing/switching/forgetting/incognito, and `StatusNotifierItem` tray + DBusMenu).
- `linux/test/xim_xvfb_test.py`: real Xlib `XOpenIM`/`XmbLookupString` end-to-end test against `sebtype-im`'s
  XIM server under Xvfb.
- `pc/linux/test-game-keys.sh`: types into an SDL2 window (`sdl-game.py`) on Xwayland through `sebtype-im`'s
  XIM while another app over `org.freedesktop.portal.IBus` types 中文, verifying per-app language isolation (#665).
- `pc/linux/test-removal.sh`: end-to-end install → setup → `--undo-all` → `dnf remove sebtype` verification.

## App checklist

In each app: type `ranh` → 然后 (中文), switch to 日本語 and type `nihongo` → 日本語, type plain
English, and check that the candidate window sits next to the text cursor and that the mouse wheel over it
pages the candidates (#443). `busctl --user call dev.sebb.SebType /dev/sebb/SebType dev.sebb.SebType.Control1 DebugInfo`
reports the active frontend and engine state.

| Path | App | Expected frontend |
|---|---|---|
| Qt6 native Wayland | Konsole, Dolphin rename, KRunner | wayland (`zwp_input_method_v1`) |
| GTK3 Flatpak | Betterbird compose | wayland |
| GTK4 / libadwaita Flatpak | Bazaar search box | wayland |
| Qt Flatpak | Haruna or KolourPaint text tool; OnlyOffice document | wayland, or ibus/xim on X11 |
| Electron native Wayland | Discord message box, T3 Code composer | wayland |
| Chromium | Google Chrome address bar and a textarea | wayland |
| Electron on XWayland | QQ, Exiled Exchange 2 | ibus / xim |
| Proprietary Qt (XCB) | WeChat | ibus (`QT_IM_MODULE=ibus IBUS_USE_PORTAL=1`) |
| XWayland Xlib/CEF | Steam client search and chat | xim (`@im=sebtype`) |
| WINE | `wine notepad`, chat in a Proton game | xim |
| Java | a Swing text field | xim |
| Password field | any login box | IME stays off |
| Private window | Chrome incognito | nothing new learned |

A field the app marks sensitive or a password field learns nothing (#270): Wayland `text-input-v3`
`sensitive_data` / `password` hints and IBus `PASSWORD` / `SENSITIVE` capabilities disable learning in
`sebtype-im`, which Chrome sets in its incognito windows. Firefox (and Zen) set no hint in private windows
on Linux, so they learn there.
