# Building, testing and measuring SebType

Every build, test and measurement command, what it needs and where its results go. The READMEs in `pc/`
describe what each PC part does and list what each of its checks verifies.

- What SebType must do: [Requirements (#1)](https://github.com/S-Sebb/SebType/issues/1)
- Settled choices: [Decisions (#2)](https://github.com/S-Sebb/SebType/issues/2)
- Which licence covers which part: the README's [Licences](../README.md#credits-and-licences)
- Build and publish a release: `android/release.sh` ([install.md](install.md#publishing-a-release))
- The Chinese data: [`data/rime/build.sh`](../data/rime/build.sh) builds it from rime-ice's and
  rime-frost's pinned releases on the host's librime, the same version as `engines/librime`, and
  `data/rime/bench/bench.sh` and `slips.sh` measure its accuracy on SebType's own librime build with its
  plugins (`linux/build-librime.sh`), whatever librime is installed (#522), rebuilt when `engines/librime` or
  what builds it changes (`linux/versions.sh`'s `librime_key`).

## Layout

| Folder | What |
|---|---|
| `android/` | The Gradle build: `app/` (the keyboard and its settings), `native/` (`libsebtype.so`: `core/` with librime and the JNI glue, and Mozc's `libmozc.so`, which it runs in-process), the build and release scripts, `test/` and `perf/` |
| `engines/` | `mozc/` and `librime/`: the one source of each engine, built for the phone and both PCs |
| `core/`, `linux/`, `windows/` | SebType's shared core and its frontends: the Fcitx5 add-on, the Windows text service and server |
| `pc/` | Linux (Fcitx5) and Windows (librime's build, Mozc's installer, SebType's installer), and the Configurator |
| `data/` | The Chinese data (`rime/`) and the English dictionary (`en-dict/`), built from pinned sources |
| `art/` | The icon, the fonts and the script that draws the launcher icons |
| `sync-server/` | The sync server you run yourself |
| `tools/` | Scripts shared by the others (`lib.sh`) and data tools |

## Building

### Where builds run

Every build runs on the machine its script runs on (#592): an agent on yanglab16, the lab's machine (96
threads), builds there, and one on nobara-pc builds on nobara-pc. Tests that need nobara-pc's desktop or
emulator (the private Fcitx5 sessions, the emulator suite, the Configurator's screens) run there, with what
nobara-pc built.

On yanglab16 the builds run in the pinned Fedora 44 (`linux/versions.sh`), as on nobara-pc: yanglab16's
Ubuntu has neither Rust nor librime. The Android build and `tools/build.sh` run in a container with
Fedora's librime and OpenCC (`fedora_container` in `tools/lib.sh`); the Linux builds use their own Fedora
container. The Android build's tools, the Android SDK and NDK, JDK 21 and sccache, are pinned and installed
on first use by `tools/android-tools.sh`. Bazel's output roots (Mozc's builds) are in the podman volume
`sebtype-bazel`: Bazel refuses a folder it doesn't own, and on the NAS every file belongs to the NAS's
user. `BAZEL_CACHE=<folder on a local disk>` names another, for a cold-cache build.

A release APK is built unsigned and signed with `apksigner` (scheme v2 alone, RSA), so two builds of a
commit are the same file. The key is on yanglab16 in `~/.config/sebtype-release`, which only
`android/release.sh` reads, so a release is built there; `SEBTYPE_UNSIGNED=1` builds one unsigned. On a
machine without a key in `~/.config/sebtype` (yanglab16 included), the test scripts that build a
release (`android/test/emulator.sh`, `privacy.sh` and the others) sign it with that machine's own test key,
`CN=SebType test key`, which `tools/lib.sh`'s `test_key` makes once in the tests' cache
(`scratch/cache/test-key`) and every run shares: don't make keys by hand or delete that one.
`android/release.sh` publishes only an APK whose signer's certificate is the release key's (by SHA-256).

Test scripts build through `tools/build.sh MINUTES NAME SCRIPT`, which runs SCRIPT in the build lock (on
yanglab16 in that Fedora container) and prints the files it made: the Configurator and its unit tests'
executable (`pc/configurator/build.sh`, for `pc/configurator/test.sh` and `pc/linux/test-setup-ime.sh`,
which run that executable instead of `cargo test`), and the Chinese data (`data/rime/build.sh`, for
`test-setup-ime.sh`, `pc/linux/compare.sh`, `data/rime/bench/bench.sh` and `slips.sh`).

CI stays on GitHub's runners: SebType is public, and a fork's PR must not run on the lab's machine. The
Windows build runs only in CI (MSVC on GitHub's Windows runners).

### Downloads

yanglab16 and the NAS share the lab's one 1 Gbit/s port, and a download at full speed stalls SSH and the
NAS for everyone. So every download a script makes is capped at 300 Mbit/s (#365): `curl --limit-rate 35M`
(`curl.exe` on Windows, never `Invoke-WebRequest`), `wget --limit-rate=35m`, dnf with
`--setopt=throttle=35M`, and one download at a time. `tools/check-downloads.py` fails on a `curl` or
`wget` command (split into words with quotes respected, continuation lines joined, comments left out)
whose last `--limit-rate` is missing or above 35M, on curl or wget run through a variable, and on
`Invoke-WebRequest`; CI runs it and its `--self-test` on every PR. It guards against an accidental
uncapped download, not a deliberate way around it. Hugging Face datasets come through
`tools/hf-fetch.sh`, which lists a pinned revision's files and fetches each with capped curl, since
`hf download` has no cap; a gated dataset's token goes from Python straight into curl's config pipe, never
on a command line or in a bash variable (`tools/test-hf-fetch.sh` checks it offline). Mozc's Bazel archives go through its capped prefetch
(`tools/mozc-bazel.sh`).

These have no cap, and are fetched once into a cache: the pinned Fedora image (podman), the Android SDK
packages (`sdkmanager`), Gradle's and Cargo's dependencies, Python packages (`uv pip`, PyTorch's several
GB once per venv) and llama.cpp's pinned commit (`git fetch --depth 1`).

### The build lock

Every heavy build runs through `build_lock` in `tools/lib.sh`: one SebType build at a time per machine,
in the queue `/tmp/agent-locks/sebtype/build.lock` (`devq status <lock>` shows it), waiting up to an
hour plus the job's expected minutes. The queue rank is `DEVQ_RANK` (default 2, lower goes first; it
orders the queue, the lock still lets one build in at a time): set it once and every build the script
starts, however nested, queues at that rank. A build that starts other builds runs them inside its own
lock, not through `build_lock` again.

Inside the lock a build runs at the lowest CPU and I/O priority (`nice -n 19 ionice -c 3`), capped in CPU
time and memory:

| | nobara-pc (16 threads, 15 GB, shared with the emulator, the person at it and other projects) | yanglab16 (96 threads, shared by the lab) |
|---|---|---|
| CPU (`BUILD_JOBS`) | 6 cores' worth: 6 compile jobs for Ninja, Bazel and cargo | 48 |
| Gradle workers (`GRADLE_WORKERS`) | 4 | 48 |
| Memory (`BUILD_MEMORY_GB`) | 8 GB | 32 GB |

### Android

```
android/build.sh release        # signed arm64-v8a release APK (keystore in ~/.config/sebtype or SEBTYPE_KEY_DIR)
android/build.sh debug          # debug arm64-v8a APK, the one the emulator tests run
android/build.sh debug-x86_64   # debug APK for an x86_64 emulator
android/build.sh unit-tests     # the app's JVM unit tests
```

It prints the APK's path last. Each run gets its own folder in `android/app/build/runs/` (hard links,
kept a day), so builds run at the same time in one checkout never hand each other's APK out. Debug
builds have a fixed version (`…-sebtype.dev`, code 1); release builds count main's commits. Android
Studio or `cd android && ./gradlew assembleDebug` work too, on nobara-pc and outside the lock.

What it builds from source, and the caches that make a rebuild quick:

| Part | Built by | Cache |
|---|---|---|
| Kotlin, Java, resources | Gradle | Gradle's build cache in `~/.gradle` (on yanglab16 in the cache folder, below), shared by every worktree |
| `libsebtype.so` (`core/` with librime, from `engines/librime` with librime-lua and octagram) | CMake | sccache; `-ffile-prefix-map` keeps the checkout's path out of the objects, so worktrees share them. Rime's third-party sources (pinned, checksum-checked) are downloaded once into `rime-android` in the cache folder |
| Mozc (`libmozc.so`, from `engines/mozc`) | Bazel (`android/native/build-mozc.sh`) | Gradle's build cache, and Bazel's disk cache in `mozc-android` in the cache folder (on yanglab16 in the `sebtype-bazel` volume) |
| The Chinese data | `data/rime/build.sh` | `rime-data-*.zip` in the cache folder |
| Mozc's dictionary (its OSS data set, from `engines/mozc`) | Bazel (`android/app/mozc-dictionary.sh`) | As `libmozc.so`: Gradle's build cache and Bazel's disk cache in `mozc-android` |

Mozc's two Bazel builds (`tools/mozc-bazel.sh`), and the Linux RPM's (`linux/build.sh`, #361), download
nothing themselves: Bazel would at full speed, and yanglab16's network port is shared.
`tools/mozc-downloads.tsv` lists everything they need, with its sha256: Bazel, the Bazel Central Registry's
files and every archive. Each build fetches what its cache lacks first, capped at 35 MB/s, into
`mozc-android` in Bazel's cache folder (shared by all three), and runs Bazel with downloads disabled. The
Linux RPM's container image gets its packages from dnf, capped too. After `engines/mozc`'s dependencies change, a
build fails for the files it lacks; `tools/mozc-downloads.sh`, run in the build container (on yanglab16,
`fedora_container`), adds them to the list.

Scripts write their test, perf and release outputs to the running task's folder,
`~/scratch/SebType/<issue>/` (`TASK_OUT` in `tools/lib.sh`): run them as `ISSUE=211 <script>`. Without
`ISSUE` the folder is named after the checkout's folder. The builds' caches and pinned tools, the Linux
setup's RPMs and Chinese data zip included, go to the cache folder (`CACHE` in `linux/versions.sh`), shared
by every worktree on the machine: `~/scratch/SebType/cache/`.

On yanglab16 a checkout in the T3 Code project (`~/t3-apps/SebType/`, a 200 GB capped disk image on the
local SSD) keeps all of it in the project, since nothing of SebType's may go to yanglab16's system disk:
the caches in `cache/sebtype/`, the task folders in `scratch/<issue>/` (`SCRATCH`), and podman's storage,
the `sebtype-bazel` volume included, in `cache/containers/`. `linux/versions.sh` sets
`CONTAINERS_STORAGE_CONF` and `XDG_CACHE_HOME` itself (writing the storage config if it's missing), so a
tmux job or a non-interactive shell builds there too. The language models' data (`tools/*-lm/`, trained on
the lab's GPU servers) stays in `~/scratch/SebType/cache/` on the NAS, which the build container mounts.
Nothing goes to `/tmp` or `~/.cache`, on either machine.

`android/release.sh` builds the release from main and publishes it ([install.md](install.md)).

### PCs

| Command | Builds |
|---|---|
| `linux/build.sh` | SebType's Linux input method RPM: the Fcitx5 add-on over `core/` with SebType's librime (`engines/librime`, static, with librime-lua and -octagram) inside and Mozc's library from `engines/mozc`, in a pinned Fedora container; it runs the core's unit tests. Bazel downloads nothing, as in the phone's Mozc builds (Android, above) |
| `linux/build-librime.sh` | SebType's librime as Fedora's librime RPMs (with its plugins) from `engines/librime`, in the same container, for the benches and the dev tools' private Fcitx5s; releases don't ship them (#527) |
| `pc/configurator/build.sh` (`cargo build --release` in `pc/configurator`) | the Configurator and its unit tests' executable; test scripts run it through `tools/build.sh` |
| `pwsh pc/windows/mozc/build.ps1`, `pc/windows/rime/build.ps1`, `windows/build.ps1` | Mozc's DLL, SebType's librime and the text service, on Windows; CI (`.github/workflows/windows-setup.yml`) builds them with SebType's installer |

`pc/linux/setup-ime.sh` builds what it installs itself ([pc/linux/README.md](../pc/linux/README.md)).

## Testing

| Command | What it checks |
|---|---|
| `android/test/emulator.sh` | The full emulator suite (below) |
| `android/test/privacy.sh` | The release APK's manifest and dex, and its install on the emulator |
| `android/test/update.sh` | The update check and install (#422) on the emulator, with a debug build and a made-up release served from this PC: About asks to notify, Check for updates finds it, the home screen's card, the request's headers, the daily job's notification, which, tapped after SebType's process died, leads to Install unknown apps, then Android's install prompt |
| `android/test/build.sh` | The build's caches and that release builds are reproducible |
| `android/test/mozc-dictionary.sh` | The phone's Japanese dictionary, built from `engines/mozc` and loaded into the PCs' Mozc: the candidates for the words in `android/test/mozc-words.tsv` (#335) |
| `tools/test-hf-fetch.sh` | `tools/hf-fetch.sh` offline: a made-up token stays out of a `bash -x` trace and goes to the Hugging Face endpoint, not to the host it redirects to (#365) |
| `tools/check-downloads.py` (`--self-test`: its own cases) | Every `curl` and `wget` download is capped at 300 Mbit/s, and no script uses `Invoke-WebRequest` (#365); CI runs it on every PR |
| `tools/test-build.sh` | `tools/build.sh`'s container finds the checkout's git repository from a worktree and from a main checkout (#608) |
| `tools/test-mozc-downloads.sh` | Mozc's capped prefetch, offline: a changed pinned digest, or a cached file that is corrupt, replaced or deleted, is fetched again, two builds can prefetch at once, the list's generator takes the module version Bazel selected (#335), and the builds' `fetch_url` tries again after a status like GitHub's 618 but not after a 404 (#708) |
| `android/test/incognito-phone.sh` | Incognito on a phone |
| `android/test/emulator-pick.sh` | `android/emulator.sh`'s queue, with stub locks |
| `MAIN_APK=<the FUTO-based app's last release> android/test/emulator.sh` | Adds `update-from-futo-app`: an update from that app keeps SebType picked and its words, Rime and Mozc data and settings (#262), and a personal word's shortcut offers the word as the old app did (#380). On a phone without root it compares the settings screens instead of the app's files (#353) |
| `android/emulator.sh -- android/test/compare-screens.py OLD_APK NEW_APK FIELD_APK OUTDIR` | Screenshots of two builds' keyboards side by side, light and dark, for judging the look |
| `android/build.sh unit-tests` | The app's unit tests |
| `android/test/english/run.sh` | English quality next to pristine AOSP and the FUTO-based app's frozen numbers (`today.json`), twice ([2026-11-15-english](perf/2026-11-15-english.md)) |
| `data/en-dict/test.sh`, `data/rime/bench/bench.sh` | The English list's rebuild and benchmark; the Chinese data's accuracy |
| `linux/build.sh` | The core's unit tests (`core/test/`: switching, Shift tap, 简/繁, あ ⇄ ア, popups, paging), in the RPM build |
| `linux/test-parallel-build.sh` | Two RPM builds from different checkouts at once each package their own code (#305); the cache keeps an RPM per sources, so a checkout reuses its own and a changed one builds another (#326) |
| `pc/linux/test-setup-ime.sh` | `setup-ime.sh` on a fake fresh account, and SebType's input method in private Fcitx5s ([pc/linux/README.md](../pc/linux/README.md)) |
| `pc/linux/test-game-keys.sh` | A game's keys while another app types 中文 (#665): an SDL2 window with text input on, on a rootful Xwayland in a nested KWin, gets W A S D H G F as typed through a private Fcitx5 running SebType, and its own Win+Space turns 中文 on there only |
| `pc/linux/test-removal.sh` | On yanglab16, in a kde-emu session of its own: this tree's RPM installed and set up, then `sebtype-setup --undo-all` and `dnf remove sebtype` leave the account's own Fcitx5 groups and keys, and the groups and input methods added after setup (#582, #611) |
| `pc/configurator/test.sh` | The Configurator in nested sessions |
| `pc/windows/setup/test-tcsbackend.sh` | SebType's installer and input methods on TCSBackEnd ([pc/windows/README.md](../pc/windows/README.md)) |
| `pc/windows/setup/test-unsynced.ps1` | Uninstall and language removal keep the words their sync couldn't send, on a Windows PC ([pc/windows/README.md](../pc/windows/README.md)) |

Each writes one line per check to a results file under `~/scratch/SebType/<issue>/`, and its logs next to it.

### Which checks a run takes

A PR runs the checks for what it changed; the full suite (about 2¼ hours on an emulator:
`chinese.py` about 75 minutes, `settings.py` an hour or more) runs for a release. For a release, the
scripts that load nobara-pc (`android/test/emulator.sh`, `android/perf/perf.sh`,
`pc/linux/test-setup-ime.sh`, `pc/configurator/test.sh`) run one after another, not side by side: they take
different locks, and together they ran the PC to a load of 9.7 for 0.3.0 (the emulator suite took 2 hours,
the GUI checks timed out). Checks that run on yanglab16 or TCSBackEnd can run beside them. `SEBTYPE_CHECKS` picks them by name prefix, comma-separated, from the names in the results:

```
SEBTYPE_CHECKS=settings-japanese,incognito android/test/emulator.sh
```

That runs those checks and what they need: always the build, the install beside FUTO Keyboard, the
locale, SebType enabled and the test field app; and the earlier `android/test/chinese.py` checks a named one
depends on (its `needs`, so `SEBTYPE_CHECKS=ranh` also runs `first-install`). `SEBTYPE_CHECKS=chinese-run` runs
all of `chinese.py`, and of `settings.py` only `settings-locale-back`, which every run ends with. The settings checks (`android/test/settings.py`) declare no such needs: a settings
check that relies on Chinese being set up runs with `first-install` named too.

Timing checks (`settings-smooth-scrolling` here) measure
speed, so they run only in the final performance run (#54, Decisions #2 2026-11-11), with `PERF_RUN=1`.
Without it they write no result line, unless `SEBTYPE_CHECKS` names
one: then it reports SKIP and says why. `android/perf/perf.sh` is a measurement of its own, run only then too,
and so is `PERF_RUN=1 pc/windows/setup/test-tcsbackend.sh`: SebType next to Microsoft's input methods
([pc/windows](../pc/windows/README.md#performance-next-to-microsoft-pinyin-and-the-microsoft-japanese-ime-659)).

### The emulator

SebType's device tests (`android/test/emulator.sh`, `privacy.sh`, `android/perf/perf.sh`) run on one headless emulator on nobara-pc, one run at a time: two
emulators ran the PC out of memory (Decisions #2, #170). `android/emulator.sh` queues each run for it:

| AVD | Serial | Guest RAM | Lock |
|---|---|---|---|
| `guide35` | `emulator-5554` | 2.5 GB | `/tmp/agent-locks/devices/emulator-guide35.lock` |

It holds that lock for the whole device part of the run, so no other run reinstalls SebType in the
middle of it; `android/test/emulator-pick.sh` checks the queue with stub locks, no emulator needed. If
the emulator isn't running it is started headless, and the run waits until it has settled (about 2
minutes after a cold boot). The run that started it stops it when its command ends, unless another run
waits in the lock's queue: then the last run of that queue stops it (#194). An idle emulator holds about
1 GB of RAM and swap. An emulator that `emulator.sh` didn't start (one started by hand or by another
project) is left running. On the
emulator it also turns on `hide_error_dialogs`: under load an app can be slow enough to get an "isn't
responding" dialog, which covers the screen and fails every UI check after it. With the setting on,
Android closes that app instead. `ANDROID_SERIAL=<serial>` picks the device
instead, a phone included.

Once it holds the lock, `android/test/emulator.sh` sets the emulator's language list to `en-US` alone
(`android/test/set-locale`, the way Settings does it; its `locale` check logs the list it replaced). A fresh
install starts SebType's languages from that list, and other tasks change it.

The AVD is Android 15 Google APIs x86_64 (`system-images;android-35;google_apis;x86_64`), Pixel 7, with
root (`su`) and ARM translation for SebType's arm64 APK. Its `config.ini` says `hw.ramSize=2G`, but the
emulator raises that to 2560 MB, its minimum for this device and Android version. It uses about 3–4 GB
of the PC's memory at its peak. To start it by hand:

```
systemd-run --user --collect --unit=emulator-guide35 ~/Android/Sdk/emulator/emulator -avd guide35 -port 5554 \
  -no-window -no-audio -no-snapshot-load -no-boot-anim
adb -s emulator-5554 emu kill   # stops it
```

Start the emulator as a unit of the user's systemd, as `emulator.sh` does, not from a shell: one started
from an agent's shell (even with `setsid` or `&`) stops when that agent's session ends.

Take its lock while you use it (`devq -m <minutes> /tmp/agent-locks/devices/emulator-guide35.lock <command>`).

## Measuring size, memory and speed

Two scripts measure SebType the same way every time (#45). They run in the final performance run of a
batch (#54), after its clean-up, not before every merge. There are no fixed budgets (Decisions #2,
2026-11-29, #659): each platform is measured next to a reference keyboard on the same device, and SebType
ships when it is no worse on any row within run-to-run noise. 0 crashes and every typed character arriving
stay absolute.

The reference keyboard's numbers are stored, one file per platform and device (#684): the phone's in
`android/perf/reference/<model>.tsv` (Gboard on the Redmi K50 Pro, `22011211C.tsv`), Linux's in
`pc/linux/perf-reference/<machine>.tsv` (Fcitx5's Pinyin and fcitx5-mozc), Windows' in
`pc/windows/perf-reference/<device>.tsv` (Weixin IME and the Microsoft Japanese IME on TCSBackEnd, #685). Each holds what the numbers depend on
(`depends` lines: the device, its OS build, the keyboard's version), when and with which harness they were
measured, and per row each run's value, so the noise is known. A comparison run measures SebType alone and
compares each row with the stored values: the noise is the larger spread of SebType's values in this run and
the stored ones. The reference is measured again only when a `depends` value changed, or a row's version (how
the harness measures it: bump it in `android/perf/reference.py`, `pc/linux/perf-compare.py` or
`pc/windows/setup/compare-table.py` when a change measures that row another way), or with `PERF_REFERENCE=1`.
The run then says why, measures the reference once and rewrites its file, to be committed with the change.
`tools/perf_reference.py` reads and writes the files; `python3 -I tools/test-perf-reference.py` checks it, and
Windows' `compare-table.py` with it, offline.
Each final run's report is in `docs/perf/`; the first, next to other IMEs, is
[2026-11-12](perf/2026-11-12.md), Linux's SebType add-on (#190) is in [2026-11-15](perf/2026-11-15.md), and the English model's rankings
and what a space gets (`perf.sh --english`, #320) in [2026-11-18-english-ranking](perf/2026-11-18-english-ranking.md).

Next to other IMEs, the same way (#54), with a 12-minute mixed-typing run (`SOAK_MIN`) for leaks and crashes:

- Android: `ANDROID_SERIAL=<serial> android/perf/perf.sh --compare` measures SebType as installed on that phone
  in 中, 日 and EN (`RUNS` times each set, default 3) and compares each row with the phone's stored reference; a
  stale one is measured first, `REF_RUNS` times (default 3), with the settings its file's `setting` lines give.
  A new phone's file starts with those lines alone, set for its keyboard. `IME_PKG=<package> perf.sh --compare`
  measures one installed keyboard alone (`IME_ID`, `KEY_ROWS`, `KEY_SPACE`; `COMPARE_ZH=1` and `COMPARE_JA=1`
  add 中 and 日, with `JA_KEY_FIRST` and `JA_KEY_SPACE` where its 日 layout's keys sit elsewhere). `--soak` is
  SebType as installed, or another keyboard with the same settings; `--compare-device` and `--soak-device` on a
  phone. Each keyboard reaches 中 and 日 by picking
  them from the list its held globe shows. SebType's 中 key → idle stops before a correction's redraw: once
  typing pauses for 300 ms, 中 weighs typo corrections (#478) and redraws the list when one wins, after its
  "SebType zh fixed" trace section. That redraw is a row of its own, SebType's alone and not compared (#687).
- Two SebType APKs (e.g. the last release and a change): `android/perf/compare-apks.sh OLD_APK NEW_APK`, their
  `--compare-device` rows alternately on the emulator, `RUNS` times each (default 2).
- Linux: `pc/linux/compare.sh` (SebType's input method next to Fedora's fcitx5-rime and fcitx5-mozc, each in a private Fcitx5).
- Windows: `ONLY=compare pc/windows/setup/test-tcsbackend.sh` (Weixin IME and Microsoft's Japanese IME;
  `COMPARE_IMES` narrows it).

### Android: `android/perf/perf.sh`

```
android/perf/perf.sh                     # builds the release APK, then measures on a free emulator (see The emulator, above)
APK=path/to.apk android/perf/perf.sh     # measures an APK you already built
ANDROID_SERIAL=<serial> android/perf/perf.sh   # any other device; the only way to run it on a phone
android/perf/perf.sh --english            # English only (install, first open, EN, fast, long): the model's rankings and spaces
```

It reinstalls SebType, so everything SebType learned on that device is lost. It then types into its
own small test field (`android/perf/PerfField.java`) with `monkey` taps, and puts the previous keyboard
back at the end. The device needs Android 14 or newer and must run arm64 apps. It takes about 20
minutes. While it runs it holds the device's devq lock, shared by all projects:
`/tmp/agent-locks/devices/emulator-<AVD>.lock`, or on a phone the lock of the PC it is plugged
into (`nobara-pc.lock`), which other projects take for the phone too.

What it measures:

| Metric | How |
|---|---|
| APK size, biggest entries | the APK file; shrunk resource names mapped back with `aapt2` |
| Installed size | `du` of the app's code, internal and external data (root shell only: emulator) |
| Memory | `dumpsys meminfo` total PSS: idle, after typing in each language, in 日 alone (only Mozc loaded: past Rime's idle stop), with all three engines loaded (fast typing right after 中 and 日), idle again once unused engines unloaded (`IDLE_UNLOAD_S`, default 200 s, just over the app's 3 minutes). Also the process's peak RSS (`VmHWM`) over its first open, which runs the first Chinese setup. Each breakdown is kept in `run/meminfo-<point>.txt` |
| Keyboard open | until the keyboard's first frame on screen: first open after install (from the field's first frame), warm (from a tap on the field after hiding the keyboard), cold (from the keyboard's process start, switching back from Gboard or FUTO with SebType stopped) |
| Per key, per language | Perfetto: the keyboard's touch dispatch (handling), the field's next frame after its text changed (key → text), the frame that drew the candidate bar's last new list (key → candidates, its `SebType candidates` section; a release build renames the views) and its first (key → first candidates: 中 draws a second list when a typing pause brings a typo correction, #478), the keyboard's last frame before the next key (key → idle) |
| English model | the English engine's own trace sections (#320), in EN, fast typing and the long field: how long each ranking of the letters typed takes (`SebType rank`), and what each space or Enter found (`SebType space`): the model's ranking ready, or waited for and how long, or the decoder's rule because the ranking came late, wasn't expected within the 400 ms wait, or wasn't asked for (no model yet) |
| 中 fast | 中's text at 60 ms per key, each Space 15 ms after its last letter (`zh-fast`): what each Space that came while the strip kept its list found (`SebType space`, #639), the model's list ready, or waited for and how long (up to 100 ms), or not expected in time (skipped on Android 14, whose trace can't tell taps 15 ms apart) |
| Jank | `dumpsys gfxinfo` and the frame timeline while typing 10 keys a second, in an empty field and in a 20,000-character one |
| Every key arrives | the same 10 keys a second: the keyboard must get every tap (Perfetto), and the field's text (a UI dump) must be what was tapped, ignoring case. The check fails naming each missing, extra or out-of-order character with its position, kept in `run/<fast\|long>.diff`. A missing touch means the taps' injection lost it, not the keyboard; autocorrect can put back a key the keyboard never got, so touches are checked first |
| Chinese first-run setup | the app's own timing of installing the bundled data and Rime's check, which the first open starts (`Engines.setUpChineseAhead`), and how many tables or prisms were compiled on the device (should be 0; root shell only) |

English runs with SebType's model (`engines/sebtype-lm`), Chinese with Rime and the bundled data (rime-ice's schema, 白霜's dictionary), Japanese with
Mozc. Each typing set runs `RUNS` times (default 3), each time in a fresh test field; the table
gives the median and the 95th percentile over all keys. English types after one keyboard restart,
because the model can stay off in the first process after install.

Results, in `~/scratch/SebType/<issue>/perf/` (or `PERF_OUT`): `perf.md` (the table), `results.txt`
(one line per check), and traces and logs in `run/`. Open a `.pftrace` in https://ui.perfetto.dev to see where
the time goes.

No typed text is recorded: the test field logs only its text length, and timing comes from
framework trace slices and frame timelines; the trace records no logs.

Notes:

- **Engines load on demand (#56).** English's model loads once the first letter is typed (an
  empty field gets the dictionary's suggestions until then) and unloads when the language switches
  or after 3 minutes without a prediction (`ENGINE_IDLE_MS`). Rime stops 3 minutes after 中 was last
  in use, or after a background setup nobody types into. Mozc unloads 3 minutes after 日 was last in
  use, and the next 日 field loads it again. So "after typing 中" has no English model in it, and "after
  fast typing EN" (right after 中 and 日) is the most that is ever loaded at once.
- **Idle is read once the keyboard settled**, 30 s after it opens (`SETTLE_S`). A new process reads
  about 25 MB higher for its first seconds (start-up Java garbage not yet collected): on the phone
  152 MB 3 s after the first open, 124 MB at 30 s.
- **The emulator gives relative numbers only.** It runs SebType's arm64 code through translation
  and renders in software. Compare an emulator run with another emulator run, never with the phone.
- **Key positions** come from SebType's uniform layout at the default keyboard height. Each typing
  check verifies the text length afterwards and fails with "taps missed the keys" if they didn't land.
  The grid is portrait's: the test field stays upright even on a phone lying on its side, and the run
  stops before any typing if the screen is turned anyway, or on a device whose natural orientation is
  landscape (#402). Monkey turns auto-rotate on when it ends, so the run puts the device's rotation
  settings back exactly as it found them afterwards. However it ends (passed, failed or interrupted), it
  also closes its test field, so the phone is back on its home screen (#587); an interrupt acts once the
  phase under way ends. `android/perf/test-rotation.sh` checks these offline, against a fake adb.

#### On the phone

The phone is shared with its owner: run this only when they agree, with the phone unlocked and
idle. Turn on USB or wireless debugging, check that `adb devices` lists it, then run
`ANDROID_SERIAL=<serial> android/perf/perf.sh`. SebType is reinstalled, so anything it learned on the phone
is lost; export its settings first if that matters. Gboard must be enabled for the cold-open check.
The installed-size row needs root, so on the phone it is SKIP; Settings → Apps → SebType → Storage
shows the same numbers. Without root, the phone can't count what Rime compiled during setup either;
the emulator run shows it.

The phone's screen must stay on the test field for the whole run. Each set of taps checks that
it does, and fails naming the window that came to the front. In #76, another project's agent opened
its app on the phone during a run (it took a different lock), and the rest of the taps went into that
app. The failure looked like SebType had come back in the wrong language.

##### Phone results (Nothing A001, Android 16, #56's branch, 2026-11-11)

Against the budgets in Decisions #2. All phases passed; the full tables, before and after, are on #56's PR.

| Budget | Phone | Met |
|---|---|---|
| APK ≤ 150 MB | 105 MB | yes |
| PSS idle ≤ 110 MB | 103 MB at first open, 94 MB in a fresh process, 123 MB idle after using all three | first open, fresh |
| PSS: EN ≤ 250 MB, 中 and 日 ≤ 150 MB | EN 214 MB, 中 128 MB, 日 150 MB alone (156 MB right after 中, with Rime still loaded) | yes, 日 alone |
| PSS with all three ≤ 320 MB | 242 MB | yes |
| No Rime deploy on the phone | Chinese set up in 1362 ms (install 729 ms); files compiled not readable without root | emulator: 0 compiled |
| Key handling p95 ≤ 8 ms | EN 10, 中 8, 日 8 ms | 中, 日 |
| Key → text p95 ≤ 50 ms (日 ≤ 60) | EN 25, 日 52 ms | yes |
| Key → candidates p95 ≤ 100 ms | EN 85, 中 64, 日 53 ms | yes |
| Warm open ≤ 150 ms, cold ≤ 1 s | warm 67 / 75 ms, cold 455 / 501 ms (median / p95) | yes |
| 10 keys a second: ≤ 1 frame in 500 late from the app, every character arrives | 88 of 88 arrived; 32 of 846 frames late from the app (20,000-character field: 63 of 840); the run before, 1 of 699 | no |
| 0 crashes | 0 | yes |

### PC (Linux): `pc/linux/perf.sh`

```
pc/linux/perf.sh                    # RUNS (default 5) repeats the engines' typing sets
FCITX_RUNS=5 pc/linux/perf.sh       # runs of each private Fcitx5 (default 3, at least 2: one has no noise)
```

It never touches the running Fcitx5 session:

- **Rime with rime-ice:** times each key followed by reading the candidate menu (as Fcitx5 does)
  through SebType's librime, on a temporary copy of `~/.local/share/fcitx5/rime` (or `RIME_DIR`; without
  rime-ice there, SebType's data with setup's patches), deleted on exit. Then it times the first deploy of
  SebType's Chinese data (`data/rime/build.sh`) with setup's patches, what a new PC or an update costs, with
  its peak memory: the tables come compiled and rime_ice's prism is built, as setup's patches change only its
  schema; the row fails if the deploy built no prism for rime_ice (the user's folder holds no dictionary
  sources, so a deploy of it without `build/` compiled nothing, #656), or another one too (a patch in
  `default.custom.yaml` goes into every schema, and rebuilt all four prisms, #666).
- **Mozc:** loads SebType's `libsebtype-mozc.so` into Python, with its own empty profile, as the add-on runs
  it (`pc/linux/perf-mozc.py`): suggestions per key, and conversion with Space. Each word is
  reverted, so nothing is learned.
- **Next to the reference keyboards (#659):** the same 中文 and 日本語 typing in a private Fcitx5 running this
  tree's build (#655), in one running the same build without its 中文 model (Rime alone), and, when the stored
  reference (`pc/linux/perf-reference/<machine>.tsv`, above) is stale or with `PERF_REFERENCE=1`, in one running
  Fcitx5's own Pinyin (fcitx5-chinese-addons) and fcitx5-mozc, each in its own D-Bus session with a throwaway
  profile, never the desktop's (`pc/linux/perf-fcitx5.py`; on nobara-pc under its lock, in a yanglab16 kde-emu
  session without one), `FCITX_RUNS` times each, in turn. Each run starts Fcitx5 twice: the first start
  (SebType's deploys Rime) gives its peak, the second is typed into. A key's time runs from its press until the
  panel's last update with none for 250 ms after it, so SebType's model's list counts, its correction after a
  300 ms pause doesn't. RSS counts the reference's mozc_server, which fcitx5-mozc runs apart; SebType runs Mozc
  inside Fcitx5. `pc/linux/perf-compare.py` makes the rows:
  - Like for like (Decisions #2 2026-11-29, #666): 中文 key → box p50 and p95 with Rime alone, 日本語's, RSS at
    start, RSS after 中文 and 日本語 without the model, and the first start's peak with it. A row compares the
    medians of the runs: SebType is worse when its median is above the reference's by more than the noise, the
    larger spread (max − min) of SebType's runs and the stored reference runs, and better when it is below by
    more; a worse row fails. Its `depends` lines are the machine (a kde-emu session counts as its host), the OS
    and kernel, and the fcitx5, fcitx5-chinese-addons and fcitx5-mozc packages' versions.
  - The 中文 model's own cost: what it adds to the 中文 key → box p50 and p95, to the RSS after 中文 and 日本語 and
    to Fcitx5's CPU time (user and system) while 中文 is typed, each run's value with the model less the same run's without it, the median. 0.3.0's, per machine, is in
    `pc/linux/perf-baseline.tsv`; the cost grew, and the row fails, when it is above 0.3.0's by more than the
    larger noise of the two. `PERF_BASELINE=1 pc/linux/perf.sh` writes the run's cost in for its machine (a
    kde-emu session counts as its host).

  SebType's RSS after 中文 is also split into anonymous memory, Rime's mapped files and libraries; each run's
  smaps is kept. The table gives the load average before and after the runs, as yanglab16 is shared.

It needs gcc, python3 with dbus and gobject, bwrap, rpm2cpio, unzip, fcitx5, devq, librime with librime-lua,
and fcitx5-chinese-addons and fcitx5-mozc for the reference (in a kde-emu session: `kde-emu <session> root dnf
install fcitx5-chinese-addons fcitx5-mozc librime-lua gcc`, with the builds made on the host first); it unpacks SebType's input method and librime
(built first when they aren't cached) and times their Rime and Mozc. It compiles against
`engines/librime`'s headers. Results: `~/scratch/SebType/<issue>/pc-perf.md` and
`pc-perf-results.txt`.

### Build and test times (#58)

Measured on nobara-pc (16 threads, 15 GB) on 2026-11-10, before Mozc and Rime were built from source (#186), with other agents' work running beside, so
numbers vary by about ±30 %. "Build" is `android/build.sh`'s own time, which it now prints apart from
the wait for the build lock; "peak" is the summed memory of the build's processes (Gradle, the Kotlin
daemon, clang, aapt2, R8). `android/test/build.sh` checks the cache and reproducibility parts on the
machine it runs on: a new checkout's debug build stays within 120 s and doesn't run Bazel (Mozc comes from
Gradle's cache), and a changed Kotlin file compiles incrementally.

| `android/build.sh …` | Before | After |
|---|---|---|
| debug, first build in a new worktree (same sources built elsewhere before) | 116 s | 14–15 s |
| debug, clean rebuild in the same worktree | 110–140 s | 18 s |
| debug, nothing in the build cache (sources nobody built yet) | 110–140 s | 73 s |
| debug, nothing changed | 12–22 s | 7–8 s |
| debug, one Kotlin file changed | 54–61 s | 17–31 s |
| debug, one string resource changed | 58 s | 8–10 s |
| debug, one C++ file changed | 11–16 s | 9–10 s |
| release, nothing cached | 175 s | 170 s |
| release, first build in a new worktree | about 175 s (a clean build) | 16–22 s |
| release, nothing changed | 12 s | 8–17 s |
| release, one Kotlin file changed | 163 s | 91–101 s (R8 shrinking the whole app is ~80 s of it; since #223 a release compiles all its Kotlin) |
| test-x86_64, clean | 130 s | 46 s |
| test-x86_64, one Kotlin file changed | 65 s | 27–29 s |
| peak memory, debug / release | 4.5 GB / 3.8 GB | 4.2 GB / 4.3–5.5 GB |

| Other builds and tests | Before | After |
|---|---|---|
| Mozc's Linux build (now in `linux/build.sh`), nothing changed / after a source change / first build | 11 s / 323 s / 490 s | unchanged |
| `pc/linux/test-setup-ime.sh` | 15 s | unchanged (mostly Fcitx5 and a Rime deploy starting) |
| `android/test/privacy.sh` (release rebuild + checks) | 13 s | 8 s |
| `android/test/typing.sh` (test APKs + 4 tests on the emulator) | 22 s build + about 55 s device | 7 s build, 58 s in all |
| `android/test/emulator.sh` | 12 s build + about 7 min device | 7 s build, 338 s in all |

The device steps are unchanged: they install fresh on purpose. A test's wall time is often mostly the
queue for the emulator's lock (`devq status /tmp/agent-locks/devices/emulator-<AVD>.lock`).

What made the difference, each measured on its own:

- **Kotlin compiles incrementally.** The in-process compiler recompiled all of the app's Kotlin on every
  change (its build report: "Non incremental … REBUILD_REASON: In-process execution"); the Kotlin daemon
  recompiles only what changed (one file: 54 → 21 s). It is capped at 2 GB and ends with the build.
- **Gradle's build cache** (`org.gradle.caching`, in `~/.gradle`, shared by every worktree) restores
  compiled Kotlin, dex and resources: a clean rebuild 103 → 41 s. To make the cache match across
  worktrees, `rootProject.name` is fixed (the project was named after the checkout's folder, which also
  went into Kotlin's internal names in the dex), and debug builds have a fixed version (code 1,
  `…-sebtype.dev`, branch `dev`): they compiled the commit count and branch into `BuildConfig`, so every
  commit missed the cache. Release builds keep the real version.
- **sccache for the app's C++** (when installed): a clean rebuild 41 → 17 s, a new worktree 41 → 15 s.
  Each build starts its own sccache server with `SCCACHE_BASEDIRS` set to the checkout's root, and
  `-ffile-prefix-map` keeps the checkout's path out of the objects, so objects are shared between
  worktrees without one worktree's paths ending up in another's library. Its preprocessor cache stays
  off (`SCCACHE_DIRECT=false`, #318): it keyed entries by those relative paths but checked the headers
  at the absolute paths of the worktree that stored them, so a worktree that changed a header in
  `core/include` handed main its objects compiled against that header (the new keyboard's first-start
  crash), with depfiles that made ninja watch that worktree's headers. `android/build.sh` rebuilds a
  CMake folder whose ninja deps still name another checkout's files; `android/test/build.sh`'s
  `sccache-checkouts` check runs here.
- **Configuration cache**: Gradle reuses the configured build (nothing changed 11 → 6 s, one Kotlin file
  24 → 17 s). `build.gradle`'s git calls go through `providers.exec`, which it allows.

Release builds stay reproducible: a release built with no build cache and with sccache compiling
everything again in one checkout and one built from the caches in another are the same file, and so are
two signed on nobara-pc (`android/test/build.sh`). Before, they differed
between checkouts (folder name in the dex, checkout path in `libjni_latinime.so`; #223: AGP's per-checkout
`.cxx/<hash>/` folder, and Rime's third-party builds in it, in the libraries' debug info and so their
build IDs) and between machines (#229: the NDK's path; Rime's recorded file times and the zip's local
times in `rime-data.zip`; Compose code from an incremental Kotlin compile, so a release compiles Kotlin
from scratch; R8 marking one method differently in `baseline.prof` with several threads, so it runs on one: always
with 48, and in one of four yanglab16 builds with 4 (#250); a release from scratch there took 143–155 s with one thread and 119–182 s with 4, so the cost is lost in the lab's load; and
Gradle signing a local release but `apksigner` a remote one, which aligned the entries differently).

Tried and not kept:

- **A Gradle daemon kept warm between builds** (10-minute idle timeout): one Kotlin file 17 → 7 s, a
  resource 8 → 3 s, nothing changed 7 → 2 s, but the idle Gradle and Kotlin daemons hold 3.5 GB until
  the timeout (`-XX:G1PeriodicGCInterval` doesn't shrink them), on a PC whose builds are capped because
  of an out-of-memory crash. Builds still end with no daemon left.
- **Gradle heap 2 GB instead of 3 GB**: no lower peak, no faster.
- **Kotlin out-of-process**: as non-incremental as in-process (60 s for one file).
- **One ABI, no minify, no lint for dev builds**: already so (each kind builds one ABI, debug doesn't
  minify, `assemble` doesn't lint).
- **ccache in the Mozc container**: a rebuild already recompiles only what changed (11 s with no change);
  ccache would only help the rare first build after a version bump.
