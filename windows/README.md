# SebType on Windows

SebType's Windows input methods, 中文 and 日本語, over SebType's [core](../core) (#190). They replace
Weasel and Mozc's Windows text service. The installer is [`pc/windows/setup`](../pc/windows), which also
says what it sets up.

- `sebtype-server.exe` (`src/server.cpp`): one per user and session, started at logon (or by the text
  service at the first key). It hosts the core — SebType's own zero-GPL 中文 Pinyin (`zh.dict` +
  `chinese.gguf`, #564), optional Wubi 86 (`wb86.dict` with Pinyin fallback and `zh_lm`, #738), and
  日本語 Kana-Kanji (`ja.dict` + `japanese.gguf`, #565) engines — and every app reaches it over a named
  pipe, `\\.\pipe\SebType.<session>.<user>` (`src/pipe.h`, `src/protocol.h`). One process means one writer
  for learned words (`%APPDATA%\SebType\chinese`, migrated once from legacy `%APPDATA%\Rime`; and
  `%APPDATA%\SebType\japanese`, migrated once from legacy `%USERPROFILE%\AppData\LocalLow\Mozc`); the
  language is each app window's own (Windows' per-window input setting, #665), which the text service sends
  with every request. `sebtype-server.exe /settings` (reloads `sebtype.conf`, swapping Pinyin/Wubi if
  `[Chinese] Scheme` changed, and reloads Japanese user words), `/deploy`, `/sync`, `/mozc` (reloads
  Japanese user stores) and `/quit` are for Setup and the Configurator. `/sync`, `/deploy-when-idle` and
  `/mozc-when-idle` (a sync's pull) wait until typing is idle (no word being typed, no key for 5 s; #373),
  as they drop what is being typed; `/deploy`, `/sync`, `/forget:zh`, and `/forget:ja` run locally when no
  server runs, so a Setup started elevated leaves no server the apps can't reach. The server's log
  (`server.log`: starts, requests over a second, the commands' failures) is in `%TEMP%\rime.sebtype`.
- `sebtype.dll` (`src/tip/`): the text service, one COM class with a 中文 (zh-CN) and a 日本語 (ja-JP)
  profile. It sends each key to the server and shows its reply:
  - Chinese keeps the pinyin in the candidate window's top row (or inline with the Configurator's pinyin row
    off, #447), Japanese types inline with Mozc's underlines (`edit.cpp`).
  - The candidate window (`candidate_window.cpp`) has Weasel's layout and metrics, in Windows' own colours (light or dark mode, the accent, high contrast; #279)
    or SebType's Picnic with the pig at the start (#162), with the same space between the candidates and
    the pig as on Linux. `%APPDATA%\SebType\sebtype.conf` `[Candidates]` sets it (`Vertical`, `FontSize`,
    `Picnic`, `PinyinRow`); the Configurator writes it, and the window reads it each time it shows (the
    pinyin row as each word starts).
  - The input indicator's button (`langbar.cpp`) shows SebType's keycaps (`pc/icons`, made into `.ico`
    files by `make_icons.py`); its right-click menu is the language's one switch, and a left click
    toggles English letters.
  - A short popup names the mode after 中文's Shift tap, in Windows' display language (#205).
  A 32-bit build of it (`x86\sebtype.dll`) serves 32-bit apps over the same pipe.

## Build

```powershell
windows/build.ps1 -Out <dir>
```

It needs Visual Studio 2022 with C++, vcpkg (opencc, linked statically), Python and git.
`.github/workflows/windows-setup.yml` runs it on GitHub's Windows runner and packs the result into Setup.
The C++ runtime is linked into each file, since the DLL loads into every app.

## Test

`pc/windows/setup/test-tcsbackend.sh` installs Setup on TCSBackEnd and types into Notepad and a TSF text
field with real keys (see [`pc/windows`](../pc/windows)). The core's own tests are in [`core/`](../core).

## Licences and credits

SebType's own code here is Apache-2.0 ([LICENSE-SebType](../LICENSE-SebType)). The candidate window is SebType's
code that takes Weasel's layout numbers (margins, spacing, corner radii, the aqua colours) from
[Weasel](https://github.com/rime/weasel) (GPL-3.0) as settings, not its code. `zh.dict` (CC BY-SA 4.0,
[data/chinese/LICENSE](../data/chinese/LICENSE)), `wb86.dict` (LGPL-3.0-or-later,
[data/wubi/LICENSE](../data/wubi/LICENSE)), and `ja.dict` (CC BY-SA 4.0,
[data/japanese/LICENSE](../data/japanese/LICENSE)) keep their licences.
