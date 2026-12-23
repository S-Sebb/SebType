# SebType on Windows

SebType's Windows input methods, 中文 and 日本語, over SebType's pure-Rust [core](../crates/sebtype-core) (#190, #870). They replace
Weasel and Mozc's Windows text service. The installer is [`pc/windows/setup`](../pc/windows), which also
says what it sets up.

- `sebtype-server.exe` ([`crates/sebtype-win-server`](../crates/sebtype-win-server), `src/server.rs`): one per user and session, started at logon (or by the text
  service at the first key). It hosts the core — SebType's own zero-GPL 中文 Pinyin (`zh.dict` +
  `chinese.sblm`, #564, #790), optional Wubi 86 (`wb86.dict` with Pinyin fallback and `zh_lm`, #738), and
  日本語 Kana-Kanji (`ja.dict` + `japanese.sblm`, #565, #790) engines — and every app reaches it over a named
  pipe, `\\.\pipe\SebType.<session>.<user>` (`src/pipe.rs`, `src/protocol.rs`). One process means one writer
  for learned words (`%APPDATA%\SebType\chinese`, migrated once from legacy `%APPDATA%\Rime`; and
  `%APPDATA%\SebType\japanese`, migrated once from legacy `%USERPROFILE%\AppData\LocalLow\Mozc` or `%LOCALAPPDATA%\Mozc`); the
  language is each app window's own (Windows' per-window input setting, #665), which the text service sends
  with every request. `sebtype-server.exe /settings` (reloads `sebtype.conf`, swapping Pinyin/Wubi if
  `[Chinese] Scheme` changed), `/deploy`, `/sync`, `/mozc` (reloads Japanese user stores) and `/quit` are
  for Setup and the Configurator. `/sync`, `/deploy-when-idle` and
  `/mozc-when-idle` (a sync's pull) wait until typing is idle (no word being typed, no key for 5 s; #373),
  as they drop what is being typed; `/deploy`, `/sync`, `/forget:zh`, and `/forget:ja` run locally when no
  server runs, so a Setup started elevated leaves no server the apps can't reach. The server's log
  (`server.log`: starts, requests over a second, the commands' failures) is in `%TEMP%\rime.sebtype`.
- `sebtype.dll` and `sebtype-en.dll` ([`crates/sebtype-win-tip`](../crates/sebtype-win-tip)): the TSF text services (`sebtype-dll` for 中文 (zh-CN) and 日本語 (ja-JP) profiles, and the lightweight `sebtype-en-dll` English passthrough). `sebtype.dll` sends each key to the server and shows its reply:
  - Chinese keeps the pinyin in the candidate window's top row (or inline with the Configurator's pinyin row
    off, #447), Japanese types inline with bunsetsu underlines (`src/edit.rs`).
  - The candidate window (`src/candidate_window.rs`) has Weasel's layout and metrics, in Windows' own colours (light or dark mode, the accent, high contrast; #279)
    or SebType's Picnic with the pig at the start (#162), with the same space between the candidates and
    the pig as on Linux. `%APPDATA%\SebType\sebtype.conf` `[Candidates]` sets it (`Vertical`, `FontSize`,
    `Picnic`, `PinyinRow`); the Configurator writes it, and the window reads it each time it shows (the
    pinyin row as each word starts).
  - The input indicator's button (`src/langbar.rs`) shows SebType's keycaps (`pc/icons`, made into `.ico`
    files by `make_icons.py`); its right-click menu is the language's one switch, and a left click
    toggles English letters.
  - A short popup names the mode after 中文's Shift tap, in Windows' display language (#205).
  32-bit builds (`x86\sebtype.dll` and `x86\sebtype-en.dll`) serve 32-bit apps over the same pipe.

## Build

```powershell
windows/build.ps1 -Out <dir>
```

It needs the Visual Studio 2022 MSVC linker, Rust/Cargo (`x86_64-pc-windows-msvc` and `i686-pc-windows-msvc`
targets), and Python. `.github/workflows/windows-setup.yml` runs it on GitHub's Windows runner and packs the
result into Setup. The C runtime is linked statically (`-C target-feature=+crt-static`), since the DLLs load
into every app.

## Test

`windows/build.ps1` runs `cargo test --profile ci-test --locked -p sebtype-win-server -p sebtype-win-tip`.
`pc/windows/setup/test-tcsbackend.sh` installs Setup on TCSBackEnd and types into Notepad and a TSF text
field with real keys (see [`pc/windows`](../pc/windows)). The core crate's tests live in
[`crates/sebtype-core`](../crates/sebtype-core).

## Licences and credits

SebType's own code here is Apache-2.0 ([LICENSE-SebType](../LICENSE-SebType)). The candidate window is SebType's
code that takes Weasel's layout numbers (margins, spacing, corner radii, the aqua colours) from
[Weasel](https://github.com/rime/weasel) (GPL-3.0) as settings, not its code. `zh.dict` (CC BY-SA 4.0,
[data/chinese/LICENSE](../data/chinese/LICENSE)), `wb86.dict` (LGPL-3.0-or-later,
[data/wubi/LICENSE](../data/wubi/LICENSE)), and `ja.dict` (CC BY-SA 4.0,
[data/japanese/LICENSE](../data/japanese/LICENSE)) keep their licences.
