#!/usr/bin/env bash
# The incognito checks of `sebtype-android-test settings` (#31) on the user's phone (ANDROID_SERIAL, default the
# Nothing A001), under its lock. It installs SebType fresh, which wipes what SebType learned there, types
# made-up words only and never touches the screen lock. Afterwards SebType and the test field are
# uninstalled, Gboard is the keyboard again and the home screen shows. The clipboard check needs a root
# shell, so it SKIPs on a phone.
# One line per check in ~/scratch/SebType/<issue>/test-incognito-phone/results.txt; logs and screenshots next to it.
# Exit 0 only if nothing fails.
set -uo pipefail
cd "$(dirname "$0")/../.."
source tools/lib.sh
test_key || exit 1

out=$TASK_OUT/test-incognito-phone; rm -rf "$out"; mkdir -p "$out"
results=$out/results.txt; : > "$results"
sdk=$ANDROID_HOME
adb=$sdk/platform-tools/adb
# Without ANDROID_SERIAL, the A001 plugged in: its serial stays out of the repo.
serial=${ANDROID_SERIAL:-$("$adb" devices -l | awk '$2 == "device" && / model:A001 / {print $1; exit}')}
lock=/tmp/agent-locks/devices/nothing-a001.lock
gboard=com.google.android.inputmethod.latin/com.android.inputmethod.latin.LatinIME

# Preflight
[[ -x $adb ]] || { echo "preflight: adb missing in $sdk"; exit 1; }
[[ -n $serial ]] || { echo "preflight: no A001 connected (or set ANDROID_SERIAL)"; exit 1; }
[[ $("$adb" -s "$serial" get-state 2>/dev/null) == device ]] || { echo "preflight: phone $serial not connected"; exit 1; }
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
field_apk=$out/field.apk
android/perf/build-field.sh "$field_apk" > "$out/field.log" 2>&1 && [[ -f $field_apk ]] ||
  { echo "preflight: test field build failed, see $out/field.log"; exit 1; }

phone_run() {
  "$adb" -s "$serial" shell input keyevent KEYCODE_WAKEUP
  # The PIN is the user's: a locked phone stops the run instead.
  if "$adb" -s "$serial" shell dumpsys window | grep -q 'mDreamingLockscreen=true\|isKeyguardShowing=true\|mShowingLockscreen=true'; then
    echo "FAIL phone-unlocked: the phone is locked; unlock it and run again"; return
  fi
  "$adb" -s "$serial" uninstall dev.sebb.sebtype >/dev/null
  if "$adb" -s "$serial" install "$apk" >/dev/null && "$adb" -s "$serial" install -r "$field_apk" >/dev/null; then
    "$adb" -s "$serial" shell ime enable dev.sebb.sebtype/org.futo.inputmethod.latin.LatinIME >/dev/null
    PATH=$(dirname "$adb"):$PATH SEBTYPE_CHECKS=incognito timeout 2400 \
      "$android_test" settings "$serial" "$results" "$out" > "$out/run.log" 2>&1 ||
      echo "FAIL incognito-run: ended early, see $out/run.log"
  else
    echo "FAIL install"
  fi
  "$adb" -s "$serial" uninstall dev.sebb.sebtype >/dev/null
  "$adb" -s "$serial" uninstall dev.sebb.sebtype.perffield >/dev/null
  "$adb" -s "$serial" shell ime set "$gboard" >/dev/null
  "$adb" -s "$serial" shell input keyevent KEYCODE_HOME
  [[ $("$adb" -s "$serial" shell settings get secure default_input_method | tr -d '\r') == "$gboard" ]] &&
    echo "PASS phone-restored: SebType uninstalled, Gboard selected, home screen" ||
    echo "FAIL phone-restored: the keyboard is $("$adb" -s "$serial" shell settings get secure default_input_method)"
}
export -f phone_run; export adb serial apk field_apk results out gboard android_test
devq -P 1 -w 1800 -m 30 -n "sebtype #31 incognito on the phone" "$lock" bash -c phone_run >> "$results"
[[ -s $results ]] || echo "FAIL device: no results (lock timeout? devq status $lock)" >> "$results"
cat "$results"

! grep -qv '^\(PASS\|SKIP\)' "$results"
