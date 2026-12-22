<p align="center">
  <img src="docs/readme/hero-banner.png" width="840" alt="SebType — One keyboard for 中文, 日本語 & English on Android, Linux, and Windows" />
</p>

<p align="center">
  <strong>SebType</strong> is a fast, private, offline keyboard for <strong>中文</strong>, <strong>日本語</strong>, and <strong>English</strong> across Android, Linux, and Windows.<br />
  Every device shares the same engines, dictionaries, and language models — so words rank the same on phone and PC.
</p>

<p align="center">
  <a href="#promo-video"><strong>Promo Video</strong></a> &nbsp;·&nbsp;
  <a href="#features"><strong>Features</strong></a> &nbsp;·&nbsp;
  <a href="#install"><strong>Install</strong></a> &nbsp;·&nbsp;
  <a href="#shortcuts"><strong>Shortcuts</strong></a> &nbsp;·&nbsp;
  <a href="#sync--privacy"><strong>Sync &amp; Privacy</strong></a> &nbsp;·&nbsp;
  <a href="#for-developers"><strong>For Developers</strong></a> &nbsp;·&nbsp;
  <a href="#credits-and-licences"><strong>Licences</strong></a>
</p>

<a id="promo-video"></a>
<p align="center">
  <a href="docs/readme/promo-en.mp4">
    <img src="docs/readme/promo-poster.png" width="780" alt="Watch the SebType promotional video: one magical keyboard for 中文, 日本語 and English — completely local or synced through your own server" />
  </a><br />
  <sub><strong>Watch the 56-second promo video</strong> (<a href="docs/readme/promo-en.mp4">720p MP4</a>) — three languages, on-device neural models, and 100% local or self-hosted private sync.</sub>
</p>

<p align="center">
  <img src="docs/readme/demo-pc.gif" width="780" alt="Animated demo of SebType typing Chinese Pinyin (nihao → 你好, abbreviated ranh → 然后), switching via language pill (中 → あ), and converting Japanese romaji (nihongo → 日本語)" /><br />
  <sub><strong>Live PC typing demo</strong> — full &amp; abbreviated Pinyin (<code>nihao</code> → 你好, <code>ranh</code> → 然后), language pill switch (<code>中</code> → <code>あ</code>), and Japanese romaji conversion (<code>nihongo</code> → 日本語).</sub>
</p>

---

## Features

### Smart, identical typing in 中文, 日本語 & English

One input method covers all three languages with built-in neural language models running completely locally — no cloud calls, no latency spikes, and identical candidate rankings across Android, Linux, and Windows.

- **中文 Pinyin & Wubi 86:** Full, abbreviated (`ranh` → **然后**), and fuzzy Pinyin, instant 简体 ⇄ 繁體 switching, inline emoji candidates, plus optional **Wubi 86** on PC.
- **日本語 Romaji Kana-Kanji:** Sentence-level conversion (`nihongo` → **日本語**), live predictions as you type, and one-key Hiragana ⇄ Katakana switching.
- **English:** Smart autocorrect and next-word prediction tuned for everyday typing.

<p align="center">
  <img src="docs/readme/pc-candidates-picnic.png" width="760" alt="SebType Picnic candidate boxes: horizontal Chinese with inline emoji, horizontal Japanese romaji, and vertical abbreviated Chinese" /><br />
  <sub><strong>Picnic candidate boxes</strong> — horizontal &amp; vertical layouts with SebType's pixel pig and inline emoji.</sub>
</p>

### One unified keyboard on Android

Switch between English, 中文, and 日本語 without fighting three different keyboard layouts or losing your typing rhythm.

- **Shared 3-language layout:** Tap **🌐** next to Space to jump between English and your last language (or hold **🌐** for all languages); keys stay in the same place across every mode.
- **Desktop-grade prediction on mobile:** Uses the exact same dictionaries and on-device language models as SebType on Linux and Windows.
- **Clean, distraction-free setup:** Installs cleanly alongside Gboard with simple Picnic settings cards for languages, keyboard feel, privacy, and self-hosted sync.

<table>
  <tr>
    <td width="58%" align="center" valign="bottom">
      <img src="docs/readme/phone-keyboard.png" width="380" alt="SebType's keyboard on Android in the Picnic look, showing Chinese candidates for ni" /><br />
      <sub><strong>Android keyboard</strong> — unified layout across 中文, 日本語 &amp; English</sub>
    </td>
    <td width="42%" align="center" valign="bottom">
      <img src="docs/readme/phone-settings.png" width="245" alt="SebType's settings on Android: Languages, Keyboard, Privacy, Sync & backup, About" /><br />
      <sub><strong>Android settings</strong> — clean Picnic cards, zero clutter</sub>
    </td>
  </tr>
</table>

### Native look & instant feedback on Linux and Windows

SebType integrates directly as a standalone Linux input method (native Wayland and XWayland apps including Steam, WINE/Proton, WeChat, and Java) and a native Windows TSF text service (`x64` and `x86` apps).

- **Picnic or System appearance:** Keep SebType's warm peach-gingham **Picnic** look, or switch to **System** mode to follow KDE Breeze Light and Dark palettes automatically.
- **Horizontal or vertical candidates:** Choose compact horizontal bars or classic vertical lists to fit your workflow.

<p align="center">
  <img src="docs/readme/pc-candidates-system.png" width="760" alt="SebType System candidate boxes in KDE Breeze Light and Dark themes" /><br />
  <sub><strong>System theme</strong> — adapts automatically to KDE Breeze Light and Dark without extra configuration.</sub>
</p>

Whenever you switch languages with **`Win+Space`** or flip Hiragana ⇄ Katakana with <strong><code>Alt+`</code></strong>, a compact **caret language pill** flashes right next to your cursor — so you always know which language is active before typing a single character, without glancing away at the system tray.

<p align="center">
  <img src="docs/readme/pc-pills.png" width="760" alt="SebType caret language switch pills: EN, 中, あ, ア" /><br />
  <sub><strong>Caret language pills</strong> — instant visual feedback on <code>Win+Space</code> and <code>Alt+`</code>.</sub>
</p>

### Configure everything in one place

**SebType Configurator** gives Linux and Windows the same clear settings experience as Android — no hand-editing config files required.

- **Languages & input rules:** Drag to reorder languages, toggle Pinyin or Wubi 86, choose 简体/繁體 defaults, and configure fuzzy pinyin, punctuation, and emoji candidates.
- **Personal dictionary & appearance:** Add custom words, switch between Picnic and System themes, and adjust candidate box orientation and sizing.
- **Privacy & sync controls:** Pause learning, wipe learned words, or connect your self-hosted sync server from one desktop app.

<p align="center">
  <img src="docs/readme/pc-configurator.png" width="720" alt="SebType Configurator showing Languages (English, 中文 Pinyin/Wubi 86, 日本語 Romaji), 简体/繁體, punctuation, and emoji toggles" /><br />
  <sub><strong>SebType Configurator</strong> (Linux &amp; Windows) — one settings app for languages, appearance, privacy, and sync.</sub>
</p>

---

## Install

Download the latest installers from **[GitHub Releases](https://github.com/S-Sebb/SebType/releases/latest)**:

| Platform | Package | Quick install |
|---|---|---|
| **Android** (`arm64-v8a`) | `SebType-<version>-arm64-v8a.apk` | Install the APK, open **SebType**, and enable it in System Settings. App ID `dev.sebb.sebtype` installs cleanly alongside Gboard and checks GitHub Releases for updates. |
| **Linux** (KDE Plasma Wayland, Fedora / Nobara) | `SebType-setup-<version>-linux-x86_64.sh` | Run `sh SebType-setup-<version>-linux-x86_64.sh` — installs SebType's standalone Linux input method and Configurator for native Wayland and XWayland apps. See [Linux setup](pc/linux/README.md). |
| **Windows** (`x64`) | `SebType-setup-<version>.exe` | Run the Picnic Setup installer — installs SebType's native TSF text service (`x64` + `x86` app support) and Configurator, with English, 中文, and 日本語 each optional. See [Windows setup](pc/windows/README.md). |

---

## Shortcuts

| Action | Android Phone | Linux & Windows PC |
|---|---|---|
| **Switch language** | Tap **🌐** next to Space (English ⇄ last language; hold **🌐** for all languages; disable *Quick switch* for EN → 中 → 日 cycling) | **`Win+Space`** — on Linux, home language ⇄ last language (pick the third from the tray menu); on Windows, native OS switch EN → 中 → 日 |
| **Temporary English letters** (in 中文 / 日本語) | — | Tap **`Shift`** once (tap again to return) |
| **简体 ⇄ 繁體** | Keyboard menu | **`Ctrl+Shift+F`** |
| **あ ⇄ ア** (Hiragana / Katakana) | Mode chip | <strong><code>Alt+`</code></strong> |

Language order is customizable in the phone's **Settings › Languages** or in **SebType Configurator**.

---

## Sync & Privacy

### Self-hosted sync
There is **no SebType cloud**. [`sync-server`](sync-server/README.md) is a lightweight self-hosted Rust HTTPS server (TLS via `rustls`) with scrypt-hashed logins that you run on your own machine. Point your phone (**Settings › Sync & backup**) and PCs (**SebType Configurator**) at your server to sync:

- Learned Chinese phrases and **My words**
- Learned Japanese conversions and personal Japanese dictionary
- Personal English dictionary and (optionally) phone crash reports with typed text stripped

Everything is saved locally first and syncs quietly in the background — typing never waits on the network.

### Privacy guarantees
- **100% offline typing:** Nothing you type ever leaves your device. The only optional network requests are sync to your own server (off by default) and the daily GitHub Releases version check (sends no device model or identifiers; toggleable in **Settings › About**).
- **Automatic incognito:** Password fields and private browser windows (Chrome/Edge incognito, Firefox private windows on Windows; sticky incognito toggle on Android) never learn new words while keeping existing vocabulary available. *(Firefox on Linux does not signal private mode to input methods.)*
- **No typed-text logs or cloud backups:** Android data is excluded from system cloud backups and device transfers. PC Configurator's **Privacy** page lets you pause learning or wipe learned words at any time.

---

## For Developers

SebType is built around a shared, Apache-2.0 Rust workspace (`crates/`), including a zero-dependency pure-Rust core (`sebtype-core`) and SIMD inference runtime (`sebtype-lm`, running on-device `SebType-Next` `.sblm` models with direct uncompressed APK `mmap` on Android), shared cleanly across Android, Linux (`sebtype-im`), and Windows (TSF).

### Repository Map

| Component | Stack | Description & Docs |
|---|---|---|
| [`crates/sebtype-core/`](crates/sebtype-core/) | Rust (zero-dep) | Shared core state, paging, expanded grid, settings (`sebtype.conf`), keycap metrics, and engine traits |
| [`crates/sebtype-lm/`](crates/sebtype-lm/) & [`engines/sebtype-lm/`](engines/sebtype-lm/README.md) | Rust / SIMD | Pure-Rust zero-dep inference runtime (AVX2+FMA+F16C, ARM64 NEON, scalar), language wrappers (`en_lm`, `zh_lm`, `ja_lm`), `sblm_bench`, and shipped `.sblm` models (`chinese.sblm`, `japanese.sblm`, `english.sblm`) |
| [`crates/sebtype-pinyin/`](crates/sebtype-pinyin/), [`sebtype-wubi/`](crates/sebtype-wubi/), [`sebtype-japanese/`](crates/sebtype-japanese/), [`sebtype-english/`](crates/sebtype-english/) | Rust | Language engines for 中文 Pinyin, optional Wubi 86, 日本語 Romaji Kana-Kanji, and English autocorrect / prediction |
| [`crates/sebtype-jni/`](crates/sebtype-jni/) & [`crates/sebtype-capi/`](crates/sebtype-capi/) | Rust FFI | JNI bridge for Android and C ABI bridge for the Linux daemon |
| [`crates/sebtype-win-server/`](crates/sebtype-win-server/), [`sebtype-win-tip/`](crates/sebtype-win-tip/), & [`windows/`](windows/README.md) | Rust / TSF / Inno Setup | Native Windows server (`sebtype-server.exe`), TSF text services (`sebtype.dll` & `sebtype-en.dll`, x64/x86), `windows/build.ps1`, and Picnic Setup installer ([`pc/windows/`](pc/windows/README.md)) |
| [`crates/sebtype-bench/`](crates/sebtype-bench/) | Rust | Evaluation harnesses and LM parity tools (`sblm_parity`, `english_core`, `zhbench`, `jabench`, etc.) |
| [`crates/sebtype-data/`](crates/sebtype-data/) & [`data/`](data/) | Rust / Python | Deterministic dictionary and emoji builders (`zh.dict`, `wb86.dict`, `ja.dict`, `en_US.dict`) |
| [`linux/`](linux/) & [`pc/linux/`](pc/linux/README.md) | C++20 / Cairo / Pango | Thin standalone Apache-2.0 `/usr/bin/sebtype-im` daemon shim (`zwp_input_method_v1`, XIM, IBus portal, Cairo/Pango UI, D-Bus StatusNotifierItem tray) linking `sebtype-capi` + Fedora RPM packaging |
| [`android/`](android/) | Kotlin / Rust JNI | `dev.sebb.sebtype` arm64 keyboard app UI with unified 3-language layout and zero-copy uncompressed APK `.sblm` / `.dict` `mmap` |
| [`pc/configurator/`](pc/configurator/) | Rust / Slint | Cross-platform desktop settings app and GUI setup wizard |
| [`sync-server/`](sync-server/README.md) | Rust | Self-hosted HTTPS sync server (`sebtype-sync`) |
| [`tools/`](tools/) | Python / Shell | `SebType-Next` training, export, and parity scripts |

### Build & Test Quickstart

```bash
# 1. Core Rust workspace & engine tests (core, wubi, lm, english, pinyin, japanese)
cargo test --profile ci-test --locked \
  -p sebtype-core -p sebtype-wubi -p sebtype-lm -p sebtype-english -p sebtype-pinyin -p sebtype-japanese

# 2. Linux RPM & standalone sebtype-im daemon (builds & runs %check in pinned Fedora container)
linux/build.sh
pc/linux/setup-ime.sh --dry-run

# 3. Android JVM unit tests & arm64-v8a APK
android/build.sh unit-tests
android/build.sh release

# 4. Desktop Configurator (Rust / Slint)
pc/configurator/build.sh
pc/configurator/test.sh
```

```powershell
# 5. Windows TSF text service & server (Rust/Cargo + Visual Studio 2022 MSVC linker + Python)
windows\build.ps1
```

```bash
# 6. Train, export, and parity-verify SebType-Next .sblm models
python3 tools/sebtype-lm/train_sblm.py {zh,ja,en} \
  --data-dir RUN_DIR/data --work-dir RUN_DIR/ckpt/NAME
python3 tools/sebtype-lm/export_sblm.py \
  --ckpt model.pt --tokenizer tokenizer.model --out model.sblm --verify
python3 tools/sebtype-lm/parity_test.py \
  --sblm-parity /path/to/sblm-parity --zh-tok /path/to/tokenizer.model --work-dir ./parity-out
```

### Downstream Quality & Latency Harnesses

| Language | Harness Script | Benchmark & Gate Script | What it measures |
|---|---|---|---|
| **English** | `android/test/english/run.sh` | `android/test/english/bench.sh` | Autocorrect (`phone-typos`, `text-typos`, `misspellings`, `apostrophes`, `contractions`, `homographs`), next-word prediction, clean false-positive guard, and p50/p95 keystroke latency |
| **中文 Chinese** | `android/test/chinese-lm/run.sh` | `android/test/chinese-lm/bench.sh` | 24 held-out suites (sentences, long phrases, typos, fuzzy pinyin, abbreviated/partial input, 9-key, next-word) + user-learning recall/antipoison/forget checks |
| **日本語 Japanese** | `android/test/japanese-lm/run.sh` | `android/test/japanese-lm/bench.sh` | PC & touch Romaji conversion, prediction (`predict-chat`, `predict-news`), typos, hiragana-stay, proper nouns, katakana loanwords, and latency |

---

## Credits and Licences

SebType's own code is licensed under the **[Apache License 2.0](LICENSE-SebType)** (Copyright 2026 S-Sebb). SebType builds its self-owned binary dictionaries, neural language models, and UI assets on openly licensed linguistic data and fonts — full provenance, corpus revisions, and copyright notices are in **[NOTICE](NOTICE)**.

<details>
<summary><strong>Licence breakdown by component</strong> (matches <code>NOTICE</code>)</summary>

| Component | Licence |
|---|---|
| **SebType's own code:** `crates/`, `linux/`, `windows/`, `pc/`, `art/`, `data/`, `docs/`, `sync-server/`, `tools/`, `engines/sebtype-lm/`, `.github/`, and `android/` (with folder-level `LICENSE` exceptions below) | Apache-2.0 ([LICENSE-SebType](LICENSE-SebType)), Copyright 2026 S-Sebb |
| **`data/en-dict/en_US.dict`** (English dictionary: AOSP en_US word list + [wordfreq](https://github.com/rspeer/wordfreq) frequencies, checked against [SCOWL](https://wordlist.aspell.net)) | Apache-2.0 (words) &amp; CC BY-SA 4.0 (frequencies) ([NOTICE](NOTICE)) |
| **`data/chinese/zh.dict`** (jieba, pypinyin, THUOCL, CC-CEDICT, OpenCC dictionaries, Unicode CLDR, SebType corpus counts &amp; reading overrides) | CC BY-SA 4.0 ([data/chinese/LICENSE](data/chinese/LICENSE)) |
| **`data/wubi/wb86.dict`** (fcitx/libime Wubi 86 table, jieba, OpenCC dictionaries) | LGPL-3.0-or-later ([data/wubi/LICENSE](data/wubi/LICENSE)) |
| **`data/japanese/ja.dict`** (Mozc OSS dictionary data, NAIST IPAdic, SudachiDict, EDRDG JMdict, Unicode CLDR, SebType corpus counts) | CC BY-SA 4.0 ([data/japanese/LICENSE](data/japanese/LICENSE)) |
| **`engines/sebtype-lm/{english,chinese,japanese}.sblm`** (`SebType-Next` models trained on open corpora listed in [NOTICE](NOTICE)) | CC BY-SA 4.0 ([engines/LICENSE](engines/LICENSE), [NOTICE](NOTICE)) |
| **`android/app/src/main/assets/emoji/emoji.txt`** (Unicode emoji list &amp; CLDR annotations + SebType ASCII faces) | Unicode License v3 |
| **Fonts &amp; tray glyph outlines** (Nunito, Pixelify Sans, Jersey 10, Noto Sans CJK) | SIL Open Font License 1.1 ([OFL-Nunito](art/fonts/OFL-Nunito.txt), [OFL-PixelifySans](art/fonts/OFL-PixelifySans.txt)) |
| **SebType Configurator Rust crates** (Slint, winit, and transitive dependencies) | MIT, Apache-2.0, BSD, BSL-1.0, ISC, Zlib, Unicode-3.0, Slint Royalty-free 2.0 (installed in `licenses\configurator\` on Windows and `/usr/share/licenses/sebtype/configurator-crates-LICENSE` on Linux) |

> *Historical note:* Until 2026-11 (#262), the Android app was based on FUTO Keyboard; the app SebType ships now contains none of its code or data (see [NOTICE](NOTICE)). The Windows candidate box takes its classic layout proportions from [Weasel](https://github.com/rime/weasel) as settings, not its code.

</details>

---

<p align="center">
  <a href="pc/linux/README.md">Linux setup</a> &nbsp;·&nbsp;
  <a href="pc/windows/README.md">Windows setup</a> &nbsp;·&nbsp;
  <a href="sync-server/README.md">Sync server</a> &nbsp;·&nbsp;
  <a href="crates/sebtype-core/">Core crate</a> &nbsp;·&nbsp;
  <a href="engines/sebtype-lm/README.md">SebType-Next LMs</a> &nbsp;·&nbsp;
  <a href="https://github.com/S-Sebb/SebType/issues">Issues</a>
</p>

<p align="center">
  <sub>All screenshots and demo animations are generated from SebType's own engines and test rigs with zero personal data.</sub>
</p>
