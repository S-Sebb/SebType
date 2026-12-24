#!/usr/bin/env bash
# Checks the SebType release APK, installs it on SebType's emulator (android/emulator.sh, or
# the device ANDROID_SERIAL names) next to stock FUTO Keyboard, then
# types Chinese with it (android/test/chinese.py): the bundled Chinese data set up in the background from
# the setup screen after a fresh install (with its notice when 中 comes up first), learning, an update
# over itself and recovery from a broken install, the 简/繁 menu switch (#36); then Japanese's あ ⇄ ア
# mode chip (#38); with MAIN_APK (the FUTO-based app's last release), last an update from it that keeps
# SebType the keyboard in use and the words learned in all three languages (update-from-futo-app, #254, #262);
# then every settings screen and SebType's own options (`sebtype-android-test settings`, #41),
# incognito (#31), sync with a local sync-server (#12, #14), importing personal data (#11), and clipboard
# history in a settings backup only when ticked (#34).
# It uninstalls SebType first, so its data is lost.
# SEBTYPE_CHECKS=a,b runs only the checks whose names start with a or b, plus what they need: the build, the
# install, the locale and settings' offline recovery tests (settings-helpers) always, and chinese's earlier checks
# they depend on; SEBTYPE_CHECKS=chinese-run runs all of chinese.py. A PR runs the checks for what it changed; a
# release runs them all. PERF_RUN=1 adds the timing checks (settings-smooth-scrolling),
# which only the final performance run uses (#54, Decisions #2 2026-11-11).
# One line per check in ~/scratch/SebType/<issue>/test-emulator/results.txt; logs next to it (one directory
# per task, so runs from parallel worktrees don't overwrite each other). Exit 0 only if all pass.
set -uo pipefail
cd "$(dirname "$0")/../.."
source tools/lib.sh
test_key || exit 1

out=$TASK_OUT/test-emulator; mkdir -p "$out"
results=$out/results.txt; : > "$results"
sdk=$ANDROID_HOME
adb=$sdk/platform-tools/adb
bt=$(ls -d "$sdk"/build-tools/* | tail -1)
futo_apk=$SCRATCH/cache/futo-keyboard-0.1.30.apk; mkdir -p "$SCRATCH/cache"

export SEBTYPE_CHECKS=${SEBTYPE_CHECKS:-} PERF_RUN=${PERF_RUN:-}
# The keyboard keeps the FUTO-based app's service name, so an update from it stays selected (#262).
pkg=dev.sebb.sebtype ime=dev.sebb.sebtype/org.futo.inputmethod.latin.LatinIME
result() { echo "$1 $2${3:+: $3}" | tee -a "$results"; }
check() { # name, command...; timeout T seconds (default 180); only if SEBTYPE_CHECKS names it or it's a step all need
  local name=$1 c; shift
  if [[ -n $SEBTYPE_CHECKS && " bumped-apk locale install-beside-futo chinese-run settings-run settings-helpers " != *" $name "* ]]; then
    for c in ${SEBTYPE_CHECKS//,/ }; do [[ $name == "$c"* ]] && break; done
    [[ $name == "$c"* ]] || return 0
  fi
  if timeout "${T:-180}" "$@" > "$out/$name.log" 2>&1; then result PASS "$name"
  else result FAIL "$name" "see $out/$name.log"; fi
}

# Preflight
[[ -x $adb ]] || { echo "preflight: adb missing in $sdk"; exit 1; }
apk=$(android/build.sh release 2> "$out/build.log" | tail -1)
[[ -f $apk ]] || { echo "preflight: release build failed, see $out/build.log"; exit 1; }
if ! command -v cargo >/dev/null 2>&1; then
  if [[ ! -x $SEBTYPE_ANDROID_RUST/bin/cargo ]]; then
    tools/android-tools.sh --rust-only > "$out/rust-tools.log" 2>&1 ||
      { echo "preflight: rust toolchain install failed, see $out/rust-tools.log"; exit 1; }
  fi
  export PATH="$SEBTYPE_ANDROID_RUST/bin:$PATH"
fi
CARGO_BUILD_JOBS="$BUILD_JOBS" cargo build --profile ci-test --locked -p sebtype-android-test > "$out/android-test-build.log" 2>&1 ||
  { echo "preflight: sebtype-android-test build failed, see $out/android-test-build.log"; exit 1; }
android_test=${CARGO_TARGET_DIR:-target}/ci-test/sebtype-android-test
[[ $android_test == /* ]] || android_test=$PWD/$android_test
[[ -x $android_test ]] || { echo "preflight: sebtype-android-test binary missing at $android_test"; exit 1; }
# update-from-futo-app installs the release over MAIN_APK, so it must be the later version.
if [[ -n ${MAIN_APK:-} ]]; then
  code() { "$bt/aapt2" dump badging "$1" | grep -o "versionCode='[0-9]*'" | tr -dc 0-9; }
  (( $(code "$apk") > $(code "$MAIN_APK") )) ||
    { echo "preflight: the release ($(code "$apk")) isn't newer than MAIN_APK ($(code "$MAIN_APK"))"; exit 1; }
fi
# The text field the Chinese checks type into: the app's own "try typing" popup isn't exported.
field_apk=$out/field.apk
android/perf/build-field.sh "$field_apk" > "$out/field.log" 2>&1 && [[ -f $field_apk ]] ||
  { echo "preflight: test field build failed, see $out/field.log"; exit 1; }
locale_dex=$out/set-locale.dex
android/test/set-locale/build.sh "$locale_dex" > "$out/set-locale.log" 2>&1 ||
  { echo "preflight: set-locale helper build failed, see $out/set-locale.log"; exit 1; }
[[ -f $futo_apk ]] || gh release download 0.1.30 -R futo-org/android-keyboard -p keyboard-0.1.30.apk -O "$futo_apk" ||
  { echo "preflight: can't download stock FUTO 0.1.30"; exit 1; }

badging=$("$bt/aapt2" dump badging "$apk")
check package-id grep -q "package: name='$pkg'" <<<"$badging"
check app-label grep -q "application-label:'SebType'" <<<"$badging"
check arm64-only bash -c "[[ \$(unzip -Z1 '$apk' 'lib/*' | cut -d/ -f2 | sort -u) == arm64-v8a ]]"
check signed-sebtype bash -c "'$bt/apksigner' verify --print-certs '$apk' | grep -q 'CN=SebType'"
# The Japanese binary lexicon (ja.dict) and model (japanese.sblm) are stored uncompressed in the APK, with no Mozc library or data (#565).
check japanese-dict-bundled bash -c 'l=$(unzip -Zl "$1") &&
  grep "assets/japanese/ja.dict$" <<<"$l" | grep -q " stor " &&
  grep "assets/japanese/japanese.sblm$" <<<"$l" | grep -q " stor " &&
  ! grep -qE "libmozc\.so|builtin_mozc_data" <<<"$l"' _ "$apk"
# One set of pages for all three languages.
assets=$(unzip -Z1 "$apk" 'assets/layouts/*')
layouts="letters.json symbols.json symbols2.json numbers.json numpad.json pin.json date.json time.json datetime.json phone.json"
check uniform-layouts bash -c 'for f in $2; do
  grep -qx "assets/layouts/$f" <<<"$1" || { echo "missing $f"; exit 1; }; done' _ "$assets" "$layouts"
# The Chinese binary lexicons (zh.dict, wb86.dict) and model (chinese.sblm) are stored uncompressed in the APK, with no Rime data (#564, #918).
check chinese-dict-bundled bash -c 'l=$(unzip -Zl "$1") &&
  grep "assets/chinese/zh.dict$" <<<"$l" | grep -q " stor " &&
  grep "assets/chinese/wb86.dict$" <<<"$l" | grep -q " stor " &&
  grep "assets/chinese/chinese.sblm$" <<<"$l" | grep -q " stor " &&
  ! grep -q "assets/rime/" <<<"$l"' _ "$apk"

# The same APK with a test marker asset added and re-signed: what an update APK looks like to the app.
bumped=$out/bumped.apk
make_bumped() {
  # A copy plus the re-zipped APK are 2 × ~110 MB: scratch goes beside the build, and the last run's
  # copy, which a nearly-full /tmp can't hold next to this run's, is dropped first.
  local d; d=$(mktemp -d "$(dirname "$apk")/bumped.XXXXXX") || return 1
  rm -f "$bumped" "$bumped.idsig"
  mkdir -p "$d/assets/chinese" &&
    date +%s > "$d/assets/chinese/.test-bump" &&
    cp "$apk" "$d/in.apk" && (cd "$d" && zip -q -X in.apk assets/chinese/.test-bump) &&
    "$bt/zipalign" -p -f 4 "$d/in.apk" "$d/bumped.apk" &&
    "$bt/apksigner" sign --ks "${SEBTYPE_KEY_DIR:-$HOME/.config/sebtype}/sebtype-release.jks" --ks-key-alias sebtype \
      --ks-pass "file:${SEBTYPE_KEY_DIR:-$HOME/.config/sebtype}/keystore.password" "$d/bumped.apk" &&
    mv "$d/bumped.apk" "$bumped"
  local rc=$?; rm -rf "$d"; return $rc
}
# timeout execs its command, so the function and what it reads go through the environment.
export -f make_bumped; export apk bt bumped out
check bumped-apk bash -c make_bumped

# The trim (#6, #262, #564, #565): no voice input, no Rime/GPL assets, no Mozc library/data, and only English, Japanese and Chinese
# translations; nothing of FUTO's: no class under org.futo but the keyboard's service, which keeps its name
# for the update (#262), and none of FUTO's files (its English model and dictionary, emoji names, layouts).
check trimmed bash -c 'bad=$(unzip -Z1 "$1" | grep -iE "futo|ml4_q6_k|main_en\.dict|emoji_i18n|supplemental_emotes|\.yaml$|^assets/rime/|libmozc\.so|builtin_mozc_data")
  [[ -z $bad ]] || { echo "still in the APK: $bad"; exit 1; }
  ! grep -q RECORD_AUDIO <<<"$2" || { echo "RECORD_AUDIO permission"; exit 1; }
  grep -qx "locales: .--_--. .ja. .zh-CN." <<<"$2" || { grep "^locales" <<<"$2"; exit 1; }
  classes=$("$3/dexdump" "$1" 2>/dev/null | sed -n "s/^  Class descriptor  : .L\(.*\);./\1/p" | tr / .)
  [[ -n $classes ]] || { echo "dexdump read no classes"; exit 1; }
  futo=$(grep "^org\.futo\." <<<"$classes" | grep -vx org.futo.inputmethod.latin.LatinIME)
  [[ -z $futo ]] || { echo "org.futo classes: $futo"; exit 1; }
  grep -qx org.futo.inputmethod.latin.LatinIME <<<"$classes" || { echo "no org.futo.inputmethod.latin.LatinIME"; exit 1; }
  echo "$(wc -l <<<"$classes") classes, only org.futo.inputmethod.latin.LatinIME under org.futo"' _ "$apk" "$badging" "$bt"

# Every licence text the credits list names ships (#262): Settings › About › Licence and credits opens them.
check licence-texts bash -c 'files=$(unzip -Z1 "$1")
  named=$(unzip -p "$1" assets/credits.tsv | grep -v "^#" | cut -f4 | tr , "\n" | sort -u | grep .)
  missing=$(while read -r f; do grep -qx "assets/$f" <<<"$files" || echo "$f"; done <<<"$named")
  [[ -z $missing ]] || { echo "named in credits.tsv, not in the APK: $missing"; exit 1; }
  echo "$(wc -l <<<"$named") licence texts, all in the APK"' _ "$apk"

# Settings' recovery when Android doesn't restart a force-stopped SebType (#352), against a fake adb.
check settings-helpers env CARGO_BUILD_JOBS="$BUILD_JOBS" cargo test --profile ci-test --locked -p sebtype-android-test -- settings_helpers

# The device steps hold one emulator's lock from the install to the last check, so no other run
# reinstalls SebType in between. They leave both keyboards installed for the manual typing check.
device_checks() {
  "$adb" -s "$serial" shell pm path org.futo.inputmethod.latin >/dev/null || "$adb" -s "$serial" install "$futo_apk"
  # A fresh install, so nothing imported earlier (a dictionary, settings) hides what the APK ships with.
  "$adb" -s "$serial" uninstall "$pkg" >/dev/null
  "$adb" -s "$serial" install "$apk" || return 1
  # The system lists a newly installed keyboard a few seconds after the install returns.
  local imes i
  for i in {1..15}; do
    imes=$("$adb" -s "$serial" shell ime list -a -s)
    grep -q "^$pkg/" <<<"$imes" && grep -q '^org.futo.inputmethod.latin/' <<<"$imes" && return 0
    sleep 2
  done
  echo "keyboards listed: $imes"; return 1
}
set_locale() { # language list to en-US only, the way Settings does: a framework restart can crash the emulator
  "$adb" -s "$serial" push "$locale_dex" /data/local/tmp/sebtype-set-locale.dex > /dev/null &&
    echo "locale was $("$adb" -s "$serial" shell app_process -cp /data/local/tmp/sebtype-set-locale.dex / \
      dev.sebb.sebtype.setlocale.SetLocale en-US | tr -d '\r')"
  "$adb" -s "$serial" shell rm -f /data/local/tmp/sebtype-set-locale.dex
  [[ $("$adb" -s "$serial" shell getprop persist.sys.locale | tr -d '\r') == en-US ]]
}
device_suite() {
  export serial=$ANDROID_SERIAL
  echo "testing $apk on $serial ($("$adb" -s "$serial" emu avd name | head -1 | tr -d '\r'))"
  [[ $("$adb" -s "$serial" shell getprop ro.product.cpu.abilist) == *arm64-v8a* ]] ||
    { result FAIL emulator "$serial can't run arm64 apps"; return 1; }
  # Rime's data is in the app's private storage (#32), which the checks read as root. A phone without root
  # runs only named checks; those that need root say so (#285), and first-install leaves out its look at
  # the built tables (SEBTYPE_ROOT).
  export SEBTYPE_ROOT=1
  if [[ $("$adb" -s "$serial" shell su 0 id -u 2>/dev/null | tr -d '\r') != 0 ]]; then
    # chinese-run names all of chinese.py: a full run, not a named check
    [[ -n $SEBTYPE_CHECKS && ",$SEBTYPE_CHECKS," != *,chinese-run,* && $serial != emulator-* ]] ||
      { result FAIL emulator "$serial has no root shell (su), needed to read the app's Rime data"; return 1; }
    SEBTYPE_ROOT=0
    echo "$serial has no root shell: checks that read the app's private data skip or fail"
  fi
  # The system language decides which of SebType's languages a fresh install starts with, and another
  # task can leave the emulator in Chinese (#106's second run: 13 checks failed for that alone).
  T=60 check locale bash -c set_locale && echo "locale en-US, $(grep -m1 '^locale was' "$out/locale.log")"
  T=300 check install-beside-futo bash -c device_checks
  if grep -q '^PASS install-beside-futo' "$results" && grep -q '^PASS bumped-apk' "$results"; then
    # first-install enables SebType and chinese.py installs the field app: a run of named checks
    # may run neither, so it does both here.
    if [[ -n $SEBTYPE_CHECKS ]]; then
      "$adb" -s "$serial" shell ime enable "$ime" >/dev/null
      "$adb" -s "$serial" install -r "$field_apk" >/dev/null
    fi
    # sebtype-android-test chinese appends its own result lines; this line only records whether it ran to the end.
    # Its ~100 checks take about 75 minutes (check-times.txt, #524); the update from MAIN_APK (the FUTO-based app
    # learning first) adds about a quarter of an hour.
    PATH=$(dirname "$adb"):$PATH T=$([[ -n ${MAIN_APK:-} ]] && echo 7200 || echo 5400) check chinese-run \
      "$android_test" chinese "$serial" "$apk" "$bumped" "$field_apk" "$results" "$out" ${MAIN_APK:+"$MAIN_APK"}
    # Every settings screen opens and SebType's own options take effect (#41); appends its own lines.
    # Its checks take about 90 minutes on a busy yanglab16 emulator (settings-check-times.txt, #546).
    PATH=$(dirname "$adb"):$PATH T=7200 check settings-run "$android_test" settings "$serial" "$results" "$out"
  else
    result SKIP chinese "needs install-beside-futo and bumped-apk"
  fi
}
export -f result check set_locale device_checks device_suite
export adb apk futo_apk field_apk locale_dex results pkg ime android_test
# The lock's queue goes by expected minutes: a full run about 165, chinese-run alone 80, MAIN_APK 15 more.
minutes=50
if [[ -z $SEBTYPE_CHECKS ]]; then minutes=165; elif [[ ",$SEBTYPE_CHECKS," == *,chinese-run,* ]]; then minutes=80; fi
(( minutes > 50 )) && [[ -n ${MAIN_APK:-} ]] && minutes=$(( minutes + 15 ))
android/emulator.sh -P 1 -w 1800 -m "$minutes" -n "sebtype test-emulator ($(basename "$PWD"))" -- bash -c device_suite \
  2> "$out/emulator.log"
# The device suite always records install-beside-futo; without it the device steps never ran, whatever the
# lock's exit status says (#241: a run passed on the host checks alone).
grep -q '^[A-Z]* emulator\|install-beside-futo' "$results" ||
  result FAIL emulator "the device steps didn't run: $(head -1 "$out/emulator.log")"

# Without MAIN_APK, update-from-futo-app's SKIP is expected.
allowed='^PASS'; [[ -n ${MAIN_APK:-} ]] || allowed+='\|^SKIP update-from-futo-app:'
! grep -qv "$allowed" "$results"
