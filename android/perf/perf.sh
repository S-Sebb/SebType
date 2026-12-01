#!/usr/bin/env bash
# Measures SebType's size, memory and speed on an Android device (#45); docs/development.md says how to read it.
#   android/perf/perf.sh          builds the release APK, then measures on a free emulator (android/emulator.sh)
# APK=<path> skips the build; ANDROID_SERIAL=<serial> measures on that device instead (the only way to
# pick a phone); RUNS (default 3) repeats each typing set. PERF_STOP="<package> ..." force-stops those apps on
# the device under its lock first, so a phone's own busy apps don't share the CPU with the run (#353).
#   android/perf/perf.sh --compare   SebType as installed on the phone ANDROID_SERIAL names, row by row against the
#                                    reference keyboard's numbers stored for it (android/perf/reference/<model>.tsv,
#                                    #684): 中, 日, EN, fast typing, opens and memory. A stale reference (another OS
#                                    build or keyboard version, a row measured another way) or PERF_REFERENCE=1 is
#                                    measured first, REF_RUNS (default 3) times, and its file rewritten to be committed
#                                    IME_PKG=<package> (IME_ID, KEY_ROWS ...) measures that installed keyboard alone the
#                                    same way: idle memory, typing, fast typing, opens (#54); COMPARE_ZH=1 adds 中,
#                                    COMPARE_JA=1 日
#   android/perf/perf.sh --english   SebType in English only: install, first open, EN, fast and long, so
#                                    the English model's rankings and spaces (#320) take minutes, not half an hour
#   android/perf/perf.sh --chinese   SebType in 中文 only: install, first open with the Chinese setup, EN and 中, for
#                                    the Chinese model's rankings and next words (#264)
#   android/perf/perf.sh --soak      SOAK_MIN (default 12) minutes of mixed typing in SebType as installed, or
#                                    another keyboard as with --compare: memory over time and keyboard process changes
# It reinstalls SebType (all its data is lost) and types into its own test field with monkey taps.
# One line per check in results.txt, the table in perf.md, traces and logs in run/, all in
# ~/scratch/SebType/<issue>/perf/ (PERF_OUT=<dir> to put them elsewhere: a run writes ~350 MB of traces),
# so runs from parallel worktrees don't overwrite each other. Exit 0 unless a check fails. Timing comes
# from Perfetto traces of framework slices and frame timelines: nothing typed is recorded.
set -uo pipefail
cd "$(dirname "$0")/../.."
source tools/lib.sh
self=$PWD/android/perf/perf.sh

export out=${PERF_OUT:-$TASK_OUT/perf}; export work=$out/run
export sdk=$ANDROID_HOME
export adb=$sdk/platform-tools/adb
export runs=${RUNS:-3}
# Idle memory is read this long after the keyboard opens: a new process's start-up garbage (about
# 25 MB of Java heap on the phone) is collected within half a minute.
export settle=${SETTLE_S:-30}
# IME_PKG and IME_ID measure another keyboard with --compare (#54); KEY_ROWS are its letter rows' and
# bottom row's centres in dp below the keyboard window's top, KEY_SPACE the space bar's centre in tenths of
# a key column. JA_KEY_FIRST (each letter row's first key centre) and JA_KEY_SPACE give its 日 layout's
# where they differ (Gboard's 日本語 QWERTY: "5 5 20" and 45, its middle row has ー after l).
export pkg=${IME_PKG:-dev.sebb.sebtype} field=dev.sebb.sebtype.perffield
export ime_id=${IME_ID:-dev.sebb.sebtype/org.futo.inputmethod.latin.LatinIME}
export key_rows=${KEY_ROWS:-69 130 190 249} key_space=${KEY_SPACE:-55} key_first="5 10 20"
export ja_key_first=${JA_KEY_FIRST:-$key_first} ja_key_space=${JA_KEY_SPACE:-$key_space}
export field_act=dev.sebb.sebtype.perffield/.PerfField
export tp=$SCRATCH/cache/trace_processor_shell-v59.1
export keys_sql=$PWD/android/perf/keys.sql opens_sql=$PWD/android/perf/opens.sql jobs_sql=$PWD/android/perf/jobs.sql
results=$out/results.txt

result() { echo "$1 $2${3:+: $3}" | tee -a "$results"; }
# A check runs one phase of this script with a timeout. The phase prints key=value lines; a phase
# that can't run prints "skip=<reason>" and exits 0.
check() { # name timeout
  local name=$1
  if timeout "$2" "$self" --phase "$name" > "$work/$name.out" 2> "$work/$name.log"; then
    if grep -q '^skip=' "$work/$name.out"; then result SKIP "$name" "$(sed -n 's/^skip=//p' "$work/$name.out")"
    else result PASS "$name" "$(grep -v '^#' "$work/$name.out" | tr '\n' ' ')"; fi
  else result FAIL "$name" "$(tail -1 "$work/$name.log") (see $work/$name.log)"; fi
}
passed() { grep -q "^PASS $1:" "$results"; } # phase
val() { sed -n "s/^$2=//p" "$work/$1.out" 2>/dev/null | tail -1; } # phase key -> value

# ---- Device helpers (run inside phases) ----
sh() { "$adb" shell "$@" | tr -d '\r'; }
pss_kb() { # [label]: total PSS of the keyboard's process (run/pid once a phase saved it, then still the
  # same process afterwards); the full breakdown stays in run/meminfo-<label>.txt
  local f=$work/meminfo-${1:-last}.txt who=$pkg kb
  [[ -s $work/pid ]] && who=$(cat "$work/pid")
  sh dumpsys meminfo "$who" > "$f"; kb=$(awk '/TOTAL PSS:/ {print $3; exit}' "$f")
  [[ $kb =~ ^[0-9]+$ ]] || { echo "no memory read for $who" >&2; return 1; }
  if [[ -s $work/pid ]]; then same_process || return 1; fi
  echo "$kb"
}
save_pid() { # the keyboard's process that the next phases measure (same_process)
  sh pidof "$pkg" > "$work/pid" && [[ -s $work/pid ]] || { echo "the keyboard isn't running" >&2; return 1; }
}
open_field() {
  # FIELD_ARGS: --compare types into a private field (no personalized learning), so a keyboard the
  # device's owner uses learns nothing from the test. Upright: the key grid is portrait's (#402).
  local o; o=$(sh am start -W -S -n "$field_act" --ez upright true ${FIELD_ARGS:-} "$@") || { echo "test field didn't open: $(tail -2 <<<"$o" | tr '\n' ' ')" >&2; return 1; }
  sleep 3
}
geometry() { # keyboard grid from the screen width and the keyboard window's top, in px, into run/geometry
  rm -f "$work/geometry" # a failed measure leaves none: no typing from an older run's grid
  local size; size=$(sh wm size | awk -F'[ x]' '/Physical/ {print $3 "x" $4}' | tail -1)
  W=${size%x*}
  dpi=$(sh wm density | awk '/Physical/ {print $3}' | tail -1)
  top=$(sh dumpsys window InputMethod | sed -n 's/.*touchable region=SkRegion((\([0-9]*\),\([0-9]*\),.*/\2/p')
  top=${top%%$'\n'*} # the first: head would close the pipe early, and the phase stops on it
  [[ -n $W && -n $dpi && -n $top ]] || { echo "keyboard window not found" >&2; return 1; }
  # The grid is a portrait screen's, its width the physical one: a turned screen's keyboard top would aim
  # every tap at other windows (#402). The physical size is the device's natural orientation's.
  (( ${size#*x} > W )) || { echo "this device's natural orientation isn't portrait ($size): the key grid is portrait's" >&2; return 1; }
  local rot # awk reads it all: dumpsys fails when its pipe closes early
  rot=$(sh dumpsys window displays | awk 'match($0, /mRotation=ROTATION_[0-9]+/) && !f++ {print substr($0, RSTART, RLENGTH)}')
  [[ $rot == mRotation=ROTATION_0 ]] || { echo "the screen isn't upright (${rot:-no rotation found}): taps would miss the keys" >&2; return 1; }
  declare -p W dpi top > "$work/geometry"
}
rotation_keep() { # monkey turns auto-rotate on when it ends: the person's rotation settings go back after the run (#402)
  local k
  for k in accelerometer_rotation user_rotation; do echo "$k $(sh settings get system $k)"; done > "$work/rotation"
}
rotation_back() {
  local k v
  # A setting that wasn't there goes again: monkey may have made it
  while read -r k v; do
    if [[ $v == null ]]; then sh settings delete system "$k" > /dev/null; else sh settings put system "$k" "$v"; fi
  done < "$work/rotation"
}
key_xy() { # key -> "x y". SebType's uniform layout has 10 key columns in every language; the row
  # centres are 69, 130, 190 and 249 dp below the keyboard's top (the action bar comes first) at
  # FUTO's default keyboard height. Positions are in tenths of a key column.
  local k=$1 rows=(qwertyuiop asdfghjkl zxcvbnm) first r pre col y ys
  read -ra ys <<<"$key_rows"; read -ra first <<<"$key_first"
  case $k in
    ' ') col=$key_space ;; G) col=30 ;; E) col=92 ;; # space, globe, enter
  esac
  if [[ -n ${col:-} ]]; then y=${ys[3]}
  else
    for r in 0 1 2; do
      pre=${rows[r]%%"$k"*}
      [[ $pre != "${rows[r]}" ]] && { col=$(( first[r] + 10 * ${#pre} )); y=${ys[r]}; break; }
    done
  fi
  [[ -n ${col:-} ]] || { echo "unknown key $k" >&2; return 1; }
  echo "$(( W * col / 100 )) $(( top + y * dpi / 160 ))"
}
taps() { # gap_ms text [space_gap_ms]: types the text with monkey (G = globe, E = enter), one tap per gap, a
  # space space_gap after the key before it
  local gap=$1 text=$2 i
  { printf 'type= raw events\ncount= 1\nspeed= 1.0\nstart data >>\n'
    for (( i = 0; i < ${#text}; i++ )); do
      echo "Tap($(key_xy "${text:i:1}" | tr ' ' ','))"
      echo "UserWait($([[ ${text:i+1:1} == ' ' ]] && echo "${3:-$gap}" || echo "$gap"))"
    done
  } > "$work/taps.txt"
  # The old script goes first: a failed push mustn't replay it
  sh rm -f /data/local/tmp/sebtype-perf-taps.txt || return 1
  "$adb" push "$work/taps.txt" /data/local/tmp/sebtype-perf-taps.txt > /dev/null || { echo "taps: push failed" >&2; return 1; }
  sh monkey -f /data/local/tmp/sebtype-perf-taps.txt 1 > /dev/null 2>&1 || { echo "taps: monkey failed" >&2; return 1; }
  on_field
}
on_field() { # the taps went to the test field; another app on top means something else drives the device (#76)
  local focus # awk reads it all: dumpsys fails when its pipe closes early
  focus=$(sh dumpsys window | awk '/mCurrentFocus/ && !f++ {sub(/.* u0 /, ""); sub(/}.*/, ""); print}')
  [[ $focus == "$field"/* ]] || { echo "${focus:-another window} took the screen while typing: is something else using this device without its lock?" >&2; return 1; }
}
trace_start() { # name: Perfetto with frame timelines, input/view slices and scheduling
  sh rm -f "/data/misc/perfetto-traces/sebtype-$1.pftrace"
  "$adb" shell 'cat > /data/misc/perfetto-configs/sebtype-perf.pbtxt' <<EOF
buffers { size_kb: 65536 fill_policy: RING_BUFFER }
write_into_file: true
file_write_period_ms: 1000
flush_period_ms: 2000
duration_ms: 600000
data_sources { config { name: "linux.ftrace" ftrace_config {
  atrace_categories: "input" atrace_categories: "view" atrace_categories: "gfx" atrace_categories: "am"
  atrace_categories: "wm" atrace_categories: "dalvik"
  atrace_apps: "$pkg" atrace_apps: "$field"
  ftrace_events: "sched/sched_switch" } } }
data_sources { config { name: "linux.process_stats" } }
data_sources { config { name: "android.surfaceflinger.frametimeline" } }
EOF
  tracer=$(sh perfetto --txt -c /data/misc/perfetto-configs/sebtype-perf.pbtxt \
    -o "/data/misc/perfetto-traces/sebtype-$1.pftrace" --background)
  sleep 2
}
trace_stop() { # name -> $work/name.pftrace
  sh kill -TERM "$tracer"
  local i; for i in {1..20}; do sh kill -0 "$tracer" 2>/dev/null || break; sleep 0.5; done
  "$adb" pull "/data/misc/perfetto-traces/sebtype-$1.pftrace" "$work/$1.pftrace" > /dev/null
}
query() { # trace sql-file; the SQL names SebType's process, swapped for the keyboard measured
  sed -e "s/'dev\.sebb\.sebtype'/'$pkg'/g" -e "s/'ev\.sebb\.sebtype'/'${pkg: -15}'/g" "$2" > "$work/query.sql"
  "$tp" -q "$work/query.sql" "$work/$1.pftrace" 2> /dev/null | grep -v '^Query executed'
}
opens() { # trace kind: keyboard open times (opens.sql), summarised by opens.py
  query "$1" "$opens_sql" > "$work/$1.opens.csv"
  python3 -I "$PWD/android/perf/opens.py" "$2" "$work/$1.opens.csv"
}
typed() { # trace -> characters each test field gained (last length - starting length), one per line
  echo "select (select cast(value as int) from counter where track_id = t.id order by ts desc limit 1)
      - (select cast(value as int) from counter where track_id = t.id order by ts limit 1)
    from process_counter_track t where t.name = 'sebperf_len'
    order by (select min(ts) from counter where track_id = t.id);" > "$work/len.sql"
  query "$1" "$work/len.sql" | grep -E '^-?[0-9]+$'
}
per_key_count() { echo $(( $(wc -l < "$work/$1.csv") - 1 )); } # trace: touches the keyboard got
per_key() { # trace: the per-key CSV, the English model's jobs, and the characters typed into each field
  query "$1" "$keys_sql" > "$work/$1.csv"
  query "$1" "$jobs_sql" > "$work/$1.jobs.csv"
  echo "keys=$(per_key_count "$1")"
  echo "typed=$(typed "$1" | paste -sd, -)"
  # Nothing in a typing trace restarts the keyboard, so each keyboard process started in it means one died.
  echo "crashes=$(query "$1" "$opens_sql" | grep -c '^"cold"' || true)"
}
typing() { # trace gap text [space_gap]: under one trace, types the text RUNS times, each into a fresh test field
  local r
  trace_start "$1"
  for (( r = 0; r < runs; r++ )); do open_field; taps "$2" "$3" "${4:-}"; sleep 5; done
  trace_stop "$1"
  per_key "$1"
  # Android 14 tells a tap's DOWN from its UP only by timing (keys.sql), so a miscount must fail here
  # rather than shift each key's window.
  local keys; keys=$(per_key_count "$1")
  (( keys == runs * ${#3} )) || { echo "$1: the keyboard got $keys touches for $(( runs * ${#3} )) taps" >&2; return 1; }
  # SebType's candidate bar traces each new list it draws (#559): with none found, key → candidates went unmeasured.
  # A --compare run may measure another keyboard, or an older SebType APK (compare-apks.sh), without that section.
  [[ -n ${compare:-} ]] || awk -F, 'NR == 1 { for (i = 1; i <= NF; i++) if ($i ~ /cand_ms/) c = i; next }
      c && $c ~ /^[0-9.]+$/ { found = 1; exit } END { exit !found }' "$work/$1.csv" ||
    { echo "$1: no key → candidates time: no \"SebType candidates\" section in the trace" >&2; return 1; }
}
landed() { # phase taps min% max%: each field's length shows that the taps hit the keys and in which
  # language (pinyin and romaji turn into fewer characters than were typed)
  local n=0 len
  for len in $(sed -n 's/^typed=//p' "$work/$1.part" | tr ',' ' '); do
    (( len * 100 >= $2 * $3 && len * 100 <= $2 * $4 )) ||
      { echo "$1: a field got $len characters from $2 taps: wrong language or taps missed the keys" >&2; return 1; }
    (( ++n ))
  done
  (( n == runs )) || { echo "$1: $n of $runs fields got text" >&2; return 1; }
}
restart_keyboard() { # stop SebType while another keyboard is active, then switch back to it
  sh ime set "$(cat "$work/other-ime")" > /dev/null; sleep 2
  sh am force-stop "$pkg"; sleep 1
  sh ime set "$ime_id" > /dev/null; sleep 5 # the emulator's cold open takes up to 2 s
}
field_text() { # the test field's text, from a fresh UI dump; fails when the dump or the field is missing
  local xml
  sh rm -f /data/local/tmp/sebtype-ui.xml || return 1
  sh uiautomator dump /data/local/tmp/sebtype-ui.xml > /dev/null || { echo "field_text: UI dump failed" >&2; return 1; }
  xml=$(sh cat /data/local/tmp/sebtype-ui.xml) || { echo "field_text: no UI dump to read" >&2; return 1; }
  sh rm -f /data/local/tmp/sebtype-ui.xml
  grep -o '<node [^>]*class="android.widget.EditText"' <<<"$xml" | sed -n 's/.* text="\([^"]*\)".*/\1/p'
}
globe_pick() { # label...: picks a language from the list that holding the globe shows. SebType's globe tap
  # toggles English ⇄ the last other language (#526) and Gboard's follows recent use, so a tap can't reach
  # every language. SebType picks where the finger lets go; Gboard's list stays up for a tap.
  local at to still
  at=$(key_xy G)
  # shellcheck disable=SC2064 # expanded now: the trap fires after this function's locals are gone
  trap "sh input motionevent UP $at" EXIT # the held touch is let go however this phase ends
  sh input motionevent DOWN $at; sleep 1
  to=$(list_spot "$@") || to=
  sh input motionevent MOVE ${to:-$at}; sh input motionevent UP ${to:-$at}; sleep 1
  trap - EXIT
  [[ -n $to ]] || { echo "none of $* in the globe's list, or the UI dump failed" >&2; return 1; }
  still=$(tries=1 list_spot "$@") || return 1 # SebType's list is closed by now: one look
  [[ $still != "$to" ]] || sh input tap $to
  sleep 2
}
list_spot() { # label...: the centre of the measured keyboard's node with one of these labels, a button first;
  # nothing when none shows within $tries (default 3) dumps. A failed dump or parse is retried too; the last
  # one's failure is returned.
  local i xml spot err
  for (( i = 1; i <= ${tries:-3}; i++ )); do
    err=
    if sh rm -f /data/local/tmp/sebtype-ui.xml && sh uiautomator dump --windows /data/local/tmp/sebtype-ui.xml > /dev/null &&
        xml=$(sh cat /data/local/tmp/sebtype-ui.xml) && spot=$(python3 -I -c '
import re, sys, xml.etree.ElementTree as ET
x = sys.stdin.read()
pkg, labels = sys.argv[1], set(sys.argv[2:])
hits = [n for n in ET.fromstring(x[x.index("<"):]).iter("node")
        if n.get("package") == pkg and {n.get("text"), n.get("content-desc")} & labels]
for n in sorted(hits, key=lambda n: n.get("class") != "android.widget.Button")[:1]:
    a, b, c, d = map(int, re.findall(r"\d+", n.get("bounds")))
    print((a + c) // 2, (b + d) // 2)' "$pkg" "$@" <<<"$xml"); then
      [[ -n $spot ]] && break
    else
      err="the UI dump or its parse failed"; spot=
    fi
    (( i < ${tries:-3} )) && sleep 0.5
  done
  sh rm -f /data/local/tmp/sebtype-ui.xml
  [[ -z $err ]] || { echo "$err" >&2; return 1; }
  echo "$spot"
}
probe_lang() { # en, zh or ja: the language the keyboard types in now, from the script of what it types, or an
  # error. "mo" and Enter: kana only in 日. Then "ka ": Han in 中 (space picks the first candidate), ka in EN.
  local text
  open_field || return 1; taps 300 moE || return 1; sleep 2
  text=$(field_text) || return 1
  [[ -n $text ]] || { echo "the language probe typed nothing: the keyboard didn't show or the taps missed" >&2; return 1; }
  if LC_ALL=C.UTF-8 grep -qP '\p{Hiragana}' <<<"$text"; then echo ja; return; fi
  open_field || return 1; taps 300 "ka " || return 1; sleep 2
  text=$(field_text) || return 1
  if LC_ALL=C.UTF-8 grep -qP '\p{Han}' <<<"$text"; then echo zh
  elif [[ $text =~ ^[A-Za-z]{2}\ $ ]]; then echo en # the field may capitalise it
  else echo "the language probe's \"ka \" typed \"$text\": neither EN, 中 nor 日" >&2; return 1; fi
}
install_field() {
  local err
  err=$("$adb" install -r "$work/perf-field.apk" 2>&1) && return
  # The field holds nothing: one signed with another machine's debug key is replaced
  if [[ $err == *INSTALL_FAILED_UPDATE_INCOMPATIBLE* ]] && "$adb" uninstall "$field" > /dev/null; then
    "$adb" install "$work/perf-field.apk" > /dev/null 2>&1 && return
  fi
  echo "field install failed: $(grep -m1 -i fail <<<"$err")" >&2; return 1
}
same_process() { # the keyboard's process is still the one save_pid saved
  local now; now=$(sh pidof "$pkg") || now=
  [[ -n $now && $now == "$(cat "$work/pid")" ]] ||
    { echo "the keyboard's process changed ($(cat "$work/pid") -> ${now:-none})" >&2; return 1; }
}
rime_user=/data/user/0/$pkg/files/rime/user # private (#32): readable only from a root shell (emulator)

# ---- Phases ----
phase_install() {
  sh settings get secure default_input_method > "$work/prev-ime"
  sh input keyevent KEYCODE_WAKEUP; sh wm dismiss-keyguard
  "$adb" uninstall "$pkg" > /dev/null || true # fresh: the first-run costs are part of the baseline
  "$adb" install "$APK" > /dev/null || { echo "install failed" >&2; return 1; }
  install_field || return 1
  # zh-deploy reads the Chinese setup that the keyboard's first process starts, as soon as it is selected.
  "$adb" logcat -c
  # The input method service can learn of a new package seconds after the install returns (HyperOS):
  # enabling it before then fails, and the first open would measure the previous keyboard.
  local i
  for i in {1..30}; do sh ime list -a -s | grep -qxF "$ime_id" && break; sleep 1; done
  sh ime enable "$ime_id" > /dev/null; sh ime set "$ime_id" > /dev/null
  [[ $(sh settings get secure default_input_method) == "$ime_id" ]] || { echo "$ime_id couldn't be selected" >&2; return 1; }
  echo "version=$(sh dumpsys package "$pkg" | sed -n 's/.*versionName=//p' | head -1)"
}
phase_first-open() { # the first keyboard open after install
  trace_start first-open
  open_field
  sleep 5
  trace_stop first-open
  geometry
  opens first-open first
  save_pid
  sleep "$settle"; local m; m=$(pss_kb idle); echo "pss_idle_kb=$m"
}
phase_en() {
  . "$work/geometry"
  # EN types into a second process, as a user would after the first day. --compare measures the process that
  # typed 中 and 日 before it, so its EN and fast typing have all three in use.
  [[ -z ${compare:-} && -s $work/other-ime ]] && restart_keyboard
  local text='the quick brown fox jumps over the lazy dog '
  typing en 700 "$text" | tee "$work/en.part"
  landed en "${#text}" 80 101
  [[ -n ${compare:-} ]] || save_pid # the second process, which 中, 日 and fast typing then measure
  local m; m=$(pss_kb en); echo "pss_kb=$m"
}
phase_zh-deploy() { # the first-run Chinese setup (install and Rime's check) since install selected SebType (#358)
  # SebType sets 中文 up ahead of its first use as its process starts (Engines.setUpChineseAhead), so this
  # runs right after first-open, reading the log install cleared. The app times the install and the check
  # itself; the setup process's peak RSS covers its first open and the setup: sampling it with dumpsys
  # meminfo would run on the keyboard's main thread during the open's trace.
  local log deadline=$(( SECONDS + 600 ))
  # brief: "W/SebType ( <pid>): <message>", the tag padded to 8 characters
  until log=$("$adb" logcat -d -v brief -s SebType | tr -d '\r'); [[ $log == *"Set up rime_ice in"* ]]; do
    (( SECONDS < deadline )) || { echo "Chinese setup didn't finish in 10 min: ${log:-no log}" >&2; return 1; }
    sleep 1
  done
  log=$(grep -m1 'Set up rime_ice in' <<<"$log"; grep -m1 'Installed the bundled' <<<"$log")
  [[ $log == *"self-test passed"* ]] || { echo "Chinese setup failed: $log" >&2; return 1; }
  echo "setup_ms=$(sed -n 's/.*Set up rime_ice in \([0-9]*\) ms.*/\1/p' <<<"$log")"
  echo "install_ms=$(sed -n 's/.*Installed the bundled [^0-9]* in \([0-9]*\) ms.*/\1/p' <<<"$log")"
  local pid now; pid=$(sed -n 's/^[A-Z]\/SebType *( *\([0-9]*\)).*Set up rime_ice in.*/\1/p' <<<"$log")
  now=$(sh pidof "$pkg")
  [[ -n $pid && $pid == "$now" ]] || { echo "the keyboard restarted after its Chinese setup (pid ${pid:-?}, now ${now:-none}): its peak memory is gone" >&2; return 1; }
  echo "rss_peak_kb=$(sh cat "/proc/$pid/status" | awk '/^VmHWM:/ {print $2}')"
  if [[ $(sh su 0 id -u 2>/dev/null) == 0 ]]; then # tables or prisms compiled here
    echo "built_on_device=$(sh su 0 ls "$rime_user/build" | grep -c '\.bin$')"
  fi
}
zh_text='nihao women jintiantianqihenhao ranhou zhongguo '
phase_zh() {
  . "$work/geometry"
  # EXPERIMENT #676: the keyboard process's CPU (utime+stime, ticks) and the battery's temperature around 中's typing
  local p0 c0 c1; p0=$(sh pidof "$pkg"); c0=$(sh cat /proc/$p0/stat | awk '{print $14 + $15}')
  echo "battery_temp_before=$(sh dumpsys battery | sed -n 's/^ *temperature: //p')"
  typing zh 700 "$zh_text" | tee "$work/zh.part"
  c1=$(sh cat /proc/$p0/stat | awk '{print $14 + $15}')
  echo "cpu_ticks=$(( c1 - c0 )) same_pid=$([[ $(sh pidof "$pkg") == "$p0" ]] && echo 1 || echo 0)"
  echo "battery_temp_after=$(sh dumpsys battery | sed -n 's/^ *temperature: //p')"
  landed zh "${#zh_text}" 10 60
  local m; m=$(pss_kb zh); echo "pss_kb=$m"
}
phase_zh-fast() { # zh's text, a key every 60 ms and each space 15 ms after its last letter, as with two thumbs:
  # the space comes while the model's list for the letters is pending (#639)
  # Android 14 tells a tap's DOWN from its UP only by a gap of 50 ms or more (keys.sql)
  [[ $(sh getprop ro.build.version.sdk) != 34 ]] || { echo "skip=Android 14: keys.sql can't tell taps 15 ms apart"; return; }
  . "$work/geometry"
  typing zh-fast 60 "$zh_text" 15 | tee "$work/zh-fast.part"
  landed zh-fast "${#zh_text}" 10 60
  # Each space's wait as its section has it, not per tap: the engine thread can reach a space after the next tap.
  echo "select (select c.name from slice c where c.parent_id = s.id) as outcome, round(s.dur / 1e6, 1) as ms
    from slice s join thread_track tt on s.track_id = tt.id join thread t using (utid)
    where s.name = 'SebType space' and s.dur >= 0 and t.upid in (select p.upid from process p
      left join thread m on m.upid = p.upid and m.tid = p.pid where p.name = 'dev.sebb.sebtype' or m.name = 'ev.sebb.sebtype');" \
    > "$work/spaces.sql"
  query zh-fast "$work/spaces.sql" > "$work/zh-fast.spaces.csv"
  echo "waits=$(grep -cE '^"?(waited|late)' "$work/zh-fast.spaces.csv" || true)"
}
ja_text='nihongo konnichiha arigatou toukyou E'
phase_ja() { # after to-ja proved the keyboard types in 日
  . "$work/geometry"
  key_first=$ja_key_first key_space=$ja_key_space
  typing ja 700 "$ja_text" | tee "$work/ja.part"
  landed ja "${#ja_text}" 10 80
  local m; m=$(pss_kb ja); echo "pss_kb=$m"
}
phase_ja-fast() { # 日's text at 100 ms a key, RUNS times: each field must end as the one typed at 700 ms a key
  # did (the reference, typed last), so a lost or swapped key shows as a different conversion
  . "$work/geometry"
  key_first=$ja_key_first key_space=$ja_key_space
  local r
  trace_start ja-fast
  for (( r = 0; r < runs; r++ )); do open_field; taps 100 "$ja_text"; sleep 5; field_text > "$work/ja-fast.$r.text"; done
  trace_stop ja-fast
  per_key ja-fast
  open_field; taps 700 "$ja_text"; sleep 5; field_text > "$work/ja-fast.ref.text"
  local keys; keys=$(per_key_count ja-fast)
  (( keys == runs * ${#ja_text} )) || { echo "ja-fast: the keyboard got $keys touches for $(( runs * ${#ja_text} )) taps" >&2; return 1; }
  LC_ALL=C.UTF-8 grep -qP '\p{Hiragana}' "$work/ja-fast.ref.text" ||
    { echo "ja-fast: the reference field holds no kana (\"$(cat "$work/ja-fast.ref.text")\"): not typed in 日" >&2; return 1; }
  echo "ref_chars=$(( $(LC_ALL=C.UTF-8 wc -m < "$work/ja-fast.ref.text") - 1 ))"
  for (( r = 0; r < runs; r++ )); do
    cmp -s "$work/ja-fast.$r.text" "$work/ja-fast.ref.text" ||
      { echo "ja-fast: field $r got \"$(cat "$work/ja-fast.$r.text")\", at 700 ms a key \"$(cat "$work/ja-fast.ref.text")\"" >&2; return 1; }
  done
  same_process
}
gfx() { # package -> janky frames and frame-time percentiles since the last reset
  sh dumpsys gfxinfo "$1" | awk -v p="$2" '
    /Total frames rendered/ {print p "_frames=" $4}
    /Janky frames:/ && !j++ {gsub(/[()%]/, "", $4); print p "_janky_pct=" $4}
    /^95th percentile/ && !q++ {sub(/ms/, "", $3); print p "_p95_ms=" $3}'
}
fast() { # name [--ei chars N]: fast typing (100 ms per key) with gfxinfo jank for both apps, and the
  # field's text against the taps: a lost or swapped key is named with its position (#49)
  local name=$1 text="the quick brown fox jumps over the lazy dog the quick brown fox jumps over the lazy dog "
  shift
  . "$work/geometry"
  trace_start "$name"
  open_field "$@" # inside the trace, so the field's starting length is in it
  sh dumpsys gfxinfo "$pkg" reset > /dev/null; sh dumpsys gfxinfo "$field" reset > /dev/null
  taps 100 "$text"
  sleep 5 # the keyboard may still be catching up
  trace_stop "$name"
  per_key "$name"
  echo "taps=${#text}"
  gfx "$pkg" ime; gfx "$field" field
  # Touches first: autocorrect can put back a key the keyboard never got, and a missing touch means
  # the taps' injection lost it, not the keyboard.
  local keys; keys=$(per_key_count "$name")
  (( keys == ${#text} )) || { echo "$name: the keyboard got $keys of ${#text} taps" >&2; return 1; }
  field_text > "$work/$name.text"
  python3 -I "$PWD/android/perf/textdiff.py" "$text" "$work/$name.text" "${3:-0}" > "$work/$name.diff" ||
    { echo "$name: the field's text isn't what was tapped: $(head -5 "$work/$name.diff" | paste -sd ";")" >&2; return 1; }
}
phase_fast() { # right after 中 and 日: all three engines are loaded
  fast fast
  local m; m=$(pss_kb all); echo "pss_kb=$m"
}
phase_long() { fast long --ei chars 20000; }
phase_unload() { # idle in EN: the engines unload after IDLE_UNLOAD_S (the app's ENGINE_IDLE_MS)
  sleep "${IDLE_UNLOAD_S:-200}"
  local m; m=$(pss_kb unloaded); echo "pss_kb=$m"
}
phase_warm-open() { # hide the keyboard and tap the field again, 5 times
  . "$work/geometry"
  open_field
  trace_start warm-open
  for i in {1..5}; do
    sh input keyevent KEYCODE_BACK; sleep 1.5
    sh input tap $(( W / 2 )) $(( top / 2 )); sleep 2.5
  done
  trace_stop warm-open
  opens warm-open warm
  # One timed open per tap: a lost, extra or never-drawn open would change the sample without failing opens.py.
  local n; n=$(grep -c '^"warm",[0-9]' "$work/warm-open.opens.csv" || true)
  (( n == 5 )) || { echo "warm-open: $n opens for 5 taps on the field" >&2; return 1; }
}
phase_cold-open() { # switch to another keyboard and back with SebType's process stopped, 3 times
  [[ -s $work/other-ime ]] || { echo "skip=no other keyboard enabled to switch from"; return; }
  open_field
  trace_start cold-open
  for i in 1 2 3; do
    sh ime set "$(cat "$work/other-ime")" > /dev/null; sleep 3
    sh am force-stop "$pkg"; sleep 1
    sh ime set "$ime_id" > /dev/null; sleep 8
  done
  trace_stop cold-open
  opens cold-open cold
  save_pid # a fresh process by design
  sleep "$settle"; local m; m=$(pss_kb fresh); echo "pss_idle_kb=$m" # a fresh process, EN, idle
}
phase_ja-alone() { # 日 with only Mozc loaded: in a fresh process, through 中 to 日, then past Rime's idle stop
  . "$work/geometry"
  open_field; globe_pick 中文; sleep 5; globe_pick 日本語; sleep 5
  [[ $(probe_lang) == ja ]] || { echo "ja-alone: the keyboard doesn't type in 日 after picking it" >&2; return 1; }
  open_field; taps 300 'nihongo konnichiha E'
  sleep "${IDLE_UNLOAD_S:-200}" # Rime stops ENGINE_IDLE_MS after 中 was left; Mozc stays while 日 is in use
  open_field; taps 300 'arigatou toukyou E'
  sleep "$settle"; local m; m=$(pss_kb ja-alone); echo "pss_kb=$m"
}
phase_sizes() { # needs a root shell (emulator): app code, internal data, external data
  [[ $(sh id -u) == 0 ]] || { echo "skip=needs a root adb shell to read app data (emulator: adb root)"; return; }
  echo "code_mb=$(sh du -sm "$(dirname "$(sh pm path "$pkg" | head -1 | cut -d: -f2)")" | cut -f1)"
  echo "data_mb=$(sh du -sm "/data/data/$pkg" | cut -f1)"
  local ext; ext=$(sh du -sm "/sdcard/Android/data/$pkg" 2>/dev/null | cut -f1)
  echo "external_mb=${ext:-0}" # none since #32
}

# ---- Another keyboard next to SebType (--compare, #54): the same field, taps and traces ----
phase_compare-setup() { # the test field and the keyboard to measure, its APK size; nothing reinstalled
  sh input keyevent KEYCODE_WAKEUP; sh wm dismiss-keyguard
  install_field || return 1
  sh ime enable "$ime_id" > /dev/null && sh ime set "$ime_id" > /dev/null
  echo "version=$(sh dumpsys package "$pkg" | sed -n 's/.*versionName=//p' | head -1)"
  local f size=0; for f in $(sh pm path "$pkg" | cut -d: -f2); do size=$(( size + $(sh stat -c %s "$f") )); done
  echo "apk_mb=$(( size / 1048576 ))"
  # A keyboard stopped while selected stops being the selected one, on HyperOS seconds after it was selected
  # again (#624): stop it while the other keyboard is selected. With none to switch from it keeps running,
  # as cold-open skips.
  [[ -s $work/other-ime ]] && restart_keyboard
  [[ $(sh settings get secure default_input_method) == "$ime_id" ]] || { echo "$ime_id isn't the selected keyboard" >&2; return 1; }
}
phase_idle() { # opened in a fresh process, settled
  open_field
  # A keyboard whose process was just stopped can come up without showing: a tap on the field shows it.
  sh input tap 540 400; sleep 5
  [[ $(sh settings get secure default_input_method) == "$ime_id" && -n $(sh pidof "$pkg") ]] ||
    { echo "$ime_id isn't the selected, running keyboard: another keyboard is open" >&2; return 1; }
  geometry
  save_pid
  sleep "$settle"; local m; m=$(pss_kb idle); echo "pss_idle_kb=$m"
}
globe_to() { # en, zh or ja: the keyboard types in that language, picked from the globe's list if it doesn't
  local now; now=$(probe_lang) || return 1
  echo "was=$now"
  [[ $now == "$1" ]] && return
  case $1 in # SebType's labels, then Gboard's
    en) globe_pick English 'English (US)' ;; zh) globe_pick 中文 简体中文 ;; ja) globe_pick 日本語 ;;
    *) echo "no language $1" >&2; return 1 ;;
  esac
  now=$(probe_lang) || return 1
  [[ $now == "$1" ]] || { echo "picked $1 from the globe's list, but the keyboard types in $now" >&2; return 1; }
}
phase_lang() { . "$work/geometry"; local l; l=$(probe_lang); echo "lang=$l"; } # as the keyboard's owner left it
phase_to-en() { . "$work/geometry"; globe_to en; }
phase_to-zh() { . "$work/geometry"; globe_to zh; }
phase_to-ja() { . "$work/geometry"; globe_to ja; }
phase_to-start() { # the measured keyboard selected first (a stopped run may have left another), then its owner's language
  . "$work/geometry"
  sh ime set "$ime_id" > /dev/null; sleep 3
  [[ $(sh settings get secure default_input_method) == "$ime_id" ]] ||
    { echo "$ime_id couldn't be selected to put its language back" >&2; return 1; }
  globe_to "$(val lang lang)"
}
typed_in() { # en, zh or ja: the soak's field so far holds the script that language's text adds last (Latin
  # only, then Han, then kana)
  local text; text=$(field_text) || return 1
  case $1 in
    en) ! LC_ALL=C.UTF-8 grep -qP '[\p{Han}\p{Hiragana}]' <<<"$text" && [[ $text == *dog* ]] ;;
    zh) LC_ALL=C.UTF-8 grep -qP '\p{Han}' <<<"$text" && ! LC_ALL=C.UTF-8 grep -qP '\p{Hiragana}' <<<"$text" ;;
    ja) LC_ALL=C.UTF-8 grep -qP '\p{Hiragana}' <<<"$text" ;;
  esac || { echo "the soak's $1 text didn't come out in $1: \"$text\"" >&2; return 1; }
}
phase_soak() { # SOAK_MIN (default 12) minutes of EN, 中 and 日 in turn, words committed: memory and crashes. Typed into
  # the private field with --compare's settings (IME_PKG and the rest), so another keyboard learns nothing
  . "$work/geometry"
  local end=$(( SECONDS + 60 * ${SOAK_MIN:-12} )) start=$SECONDS n=0 p pid0 changes=0 m
  globe_to en > /dev/null
  same_process; pid0=$(cat "$work/pid") # still idle's process
  while (( SECONDS < end )); do
    open_field
    # Each language's text must come out in its script: a pick that didn't switch fails the cycle
    taps 150 'the quick brown fox jumps over the lazy dog '; typed_in en; globe_pick 中文 简体中文
    taps 150 'nihao women jintiantianqihenhao '; typed_in zh; globe_pick 日本語
    (key_first=$ja_key_first key_space=$ja_key_space; taps 150 'nihongo konnichiha arigatou E'); typed_in ja
    globe_pick English 'English (US)'
    (( ++n ))
    p=$(sh pidof "$pkg") || { echo "the keyboard isn't running after cycle $n" >&2; return 1; }
    [[ $p == "$pid0" ]] || { echo "pid_change=cycle $n: $pid0 -> $p"; (( ++changes )); pid0=$p; echo "$p" > "$work/pid"; }
    m=$(pss_kb soak); echo "sample=t$(( SECONDS - start ))s pss_kb=$m"
  done
  echo "cycles=$n"; echo "pid_changes_seen=$changes"
  local last; last=$(probe_lang)
  [[ $last == en ]] || { echo "the soak's last cycle didn't end in EN but in $last: its samples don't count" >&2; return 1; }
}

on_exit() { # [command]: when the device steps end, however they end, the phone is left as the run found it:
  # the keyboard (the command, first: it may tap, and monkey turns auto-rotate on), rotation, no files of
  # the run, and the test field closed (#587)
  trap "${1:+$1; }rotation_back; "'sh am force-stop "$field"; sh rm -f /data/misc/perfetto-traces/sebtype-*.pftrace \
    /data/misc/perfetto-configs/sebtype-perf.pbtxt /data/local/tmp/sebtype-perf-taps.txt /data/local/tmp/sebtype-ui.xml' EXIT
  trap 'exit 143' TERM; trap 'exit 130' INT
}

keyboard_setup() { # --compare and --soak, under the device lock: the test field, the keyboard selected in a
  # fresh process (idle), and the language its owner left it in (lang). However the run ends, put_back
  # leaves the keyboard in that language and the selected and enabled keyboards as they were.
  export FIELD_ARGS='--es kind private' # the keyboard learns nothing from the test
  { sh ime list -s | grep -v "^$pkg/" | grep -m1 -e '^com.google.android.inputmethod.latin/' -e '^org.futo.inputmethod.latin/' -e '^dev.sebb.sebtype/'; } > "$work/other-ime"
  sh settings get secure default_input_method > "$work/prev-ime"
  if sh ime list -s | grep -qxF "$ime_id"; then echo 1; else echo 0; fi > "$work/was-enabled"
  rotation_keep
  on_exit put_back
  check compare-setup 300; passed compare-setup || return 1
  check idle 120; passed idle || return 1 # its grid aims every tap after it
  check lang 120; passed lang || return 1
}
put_back() { # the keyboard's language (to-start, if the run didn't get there), then the selected and enabled keyboards
  if passed lang && ! passed to-start; then check to-start 300; fi
  local prev; prev=$(cat "$work/prev-ime")
  sh ime set "$prev" > /dev/null
  [[ $(sh settings get secure default_input_method) == "$prev" ]] || result FAIL put-back "$prev isn't selected again"
  if [[ $(cat "$work/was-enabled") == 0 ]]; then
    sh ime disable "$ime_id" > /dev/null
    ! sh ime list -s | grep -qxF "$ime_id" || result FAIL put-back "$ime_id is still enabled"
  fi
}

compare_steps() { # under the device lock: another keyboard (IME_PKG, IME_ID, KEY_ROWS)
  export compare=1
  keyboard_setup || return 1
  # COMPARE_ZH=1 and COMPARE_JA=1: 中, then 日, then English in the same process, so EN's and fast typing's
  # memory has all three in use. Each language is measured only once the probe shows the keyboard types in it.
  if [[ -n ${COMPARE_ZH:-} ]]; then check to-zh 120; passed to-zh && check zh 600; fi
  if [[ -n ${COMPARE_JA:-} ]]; then check to-ja 120; passed to-ja && { check ja 600; check ja-fast 300; }; fi
  check to-en 120; passed to-en || return 1
  check en 600
  check fast 300
  check long 300
  check warm-open 300
  check cold-open 300
  check to-start 300
}

soak_steps() { # under the device lock: SebType as installed, or another keyboard as with --compare
  export compare=1
  keyboard_setup || return 1
  check soak $(( 60 * ${SOAK_MIN:-12} + 300 ))
  check to-start 300
}

device_steps() { # under the device lock
  [[ $(sh getprop ro.product.cpu.abilist) == *arm64-v8a* ]] || { echo "$ANDROID_SERIAL can't run arm64 apps" >&2; return 1; }
  (( $(sh getprop ro.build.version.sdk) >= 34 )) || { echo "$ANDROID_SERIAL: needs Android 14+ (older trace formats are untested)" >&2; return 1; }
  echo "measuring $APK on $ANDROID_SERIAL ($(sh getprop ro.product.model), Android $(sh getprop ro.build.version.release))"
  # PERF_STOP: the person's apps that would compete for the CPU on a phone (#353), stopped here under the
  # lock and not started again; the phone then settles before the run.
  if [[ -n ${PERF_STOP:-} ]]; then
    for p in $PERF_STOP; do sh am force-stop "$p"; done
    sleep 30
    for p in $PERF_STOP; do [[ -z $(sh pidof "$p") ]] || { echo "$p came back after force-stop" >&2; return 1; }; done
    echo "stopped $PERF_STOP; media sessions playing: $(sh dumpsys media_session | grep -c 'state=PlaybackState {state=3')"
  fi
  echo "memory: $(sh "grep -E 'MemAvailable|SwapTotal|SwapFree' /proc/meminfo" | tr -s ' ' | tr '\n' ' ')"
  # Another keyboard to switch from for the cold open (the phone keeps Gboard for banking apps).
  # Gboard first: stock FUTO crashes in Mozc on the emulator.
  { sh ime list -s | grep -m1 '^com.google.android.inputmethod.latin/' ||
    sh ime list -s | grep -m1 '^org.futo.inputmethod.latin/'; } > "$work/other-ime"
  rotation_keep
  on_exit 'sh ime set "$(cat "$work/prev-ime")" > /dev/null'
  check install 600; passed install || return 1
  check first-open 120; passed first-open || return 1 # its grid aims every tap after it
  check zh-deploy 660
  check en 600
  if [[ -n ${english:-} ]]; then check fast 300; check long 300; return; fi
  check to-zh 120
  if passed to-zh; then check zh 600; check zh-fast 300; fi
  [[ -n ${chinese:-} ]] && return
  check to-ja 120
  passed to-ja && check ja 600
  check to-en 120; passed to-en || return 1
  check fast 300
  check long 300
  check unload 400
  check warm-open 300
  check cold-open 300
  check ja-alone 600
  check sizes 120
}

if [[ ${1:-} == --phase ]]; then
  # Names the innermost failing command in the FAIL line; failing functions have said why already.
  set -eE; trap 'declare -F "${BASH_COMMAND%% *}" > /dev/null || [[ $BASH_COMMAND == return* || $BASH_COMMAND == *phase_* ]] ||
    echo "line ${BASH_LINENO[0]} in ${FUNCNAME[1]:-main}: ${FUNCNAME[0]:-} $BASH_COMMAND failed" >&2' ERR
  trap 'exit 143' TERM # a phase stopped by its check's timeout still runs its EXIT trap (globe_pick's)
  "phase_$2"; exit
fi
if [[ ${1:-} == --device ]]; then device_steps; exit; fi
if [[ ${1:-} == --compare-device ]]; then compare_steps; exit; fi
if [[ ${1:-} == --soak-device ]]; then soak_steps; exit; fi

# ---- SebType against the phone's stored reference keyboard (--compare without IME_PKG, #684) ----
# Each side is a run of this script with IME_PKG, in its own folder: the reference's REF_RUNS times with the
# stored file's settings when it is stale, then SebType's. The rows are reference.py's: a change to a phase here (or
# to keys.sql or opens.sql) that measures a row another way bumps that row's version there.
reference_runs() {
  local n
  for (( n = 1; n <= ${REF_RUNS:-3}; n++ )); do
    env -u SETTLE_S "${settings[@]}" COMPARE_ZH=1 COMPARE_JA=1 PERF_OUT="$out/reference-$n" "$self" --compare > "$out/reference-$n.log" 2>&1 ||
      { result FAIL reference "$ref_pkg's run $n failed, see $out/reference-$n.log"; return 1; }
  done
  python3 -I android/perf/reference.py write "$ref" "$model" "$os" "$keyboard" "$harness" "$out"/reference-*/run ||
    { result FAIL reference "its rows couldn't be written to $ref"; return 1; }
}
compare_reference() {
  local model os keyboard ref ref_pkg settings harness why name label s r noise verdict d
  [[ -n ${ANDROID_SERIAL:-} ]] ||
    { echo "preflight: --compare compares with a phone's stored reference: name the phone (ANDROID_SERIAL), or measure one keyboard alone with IME_PKG"; return 1; }
  model=$(sh getprop ro.product.model) os=$(sh getprop ro.build.fingerprint)
  ref=android/perf/reference/$model.tsv
  [[ -f $ref ]] || { echo "preflight: no $ref: start it with another phone's setting lines, set for this one's keyboard; the next run measures it"; return 1; }
  mapfile -t settings < <(python3 -I android/perf/reference.py settings "$ref")
  ref_pkg=$(printf '%s\n' "${settings[@]}" | sed -n 's/^IME_PKG=//p')
  [[ -n $ref_pkg && $ref_pkg != dev.sebb.sebtype ]] || { echo "preflight: $ref names no other keyboard (setting IME_PKG)"; return 1; }
  d=$(sh dumpsys package "$ref_pkg")
  keyboard="$ref_pkg $(sed -n 's/.*versionName=//p' <<<"$d" | head -1) (versionCode $(sed -n 's/.*versionCode=\([0-9]*\).*/\1/p' <<<"$d" | head -1))"
  [[ $keyboard != *" (versionCode )" ]] || { echo "preflight: $ref_pkg isn't installed on $model"; return 1; }
  # A reference measured with uncommitted harness changes says so
  harness=$(git rev-parse --short HEAD)$([[ -z $(git status --porcelain -- android/perf tools/perf_reference.py ':!android/perf/reference') ]] || echo +changes)
  rm -rf "$out"/reference-* "$out/sebtype"
  why=$(python3 -I android/perf/reference.py stale "$ref" "$model" "$os" "$keyboard")
  if [[ -n $why || ${PERF_REFERENCE-} == 1 ]]; then
    why=${why:-PERF_REFERENCE=1}; why=${why//$'\n'/; }
    echo "measuring $ref_pkg ${REF_RUNS:-3} times first: $why"
    reference_runs || return 1
    result PASS reference "$ref_pkg measured (${why}); $ref rewritten: commit it"
  fi
  # SebType with all three languages, as the reference was: its own phases' lines join this run's
  # The stored reference read memory after the default settle (SETTLE_S): so does SebType here
  env -u SETTLE_S IME_PKG=dev.sebb.sebtype COMPARE_ZH=1 COMPARE_JA=1 PERF_OUT="$out/sebtype" "$self" --compare > "$out/sebtype.log" 2>&1
  [[ -s $out/sebtype/results.txt ]] && tee -a "$results" < "$out/sebtype/results.txt" || result FAIL sebtype "no results, see $out/sebtype.log"
  python3 -I android/perf/reference.py compare "$ref" "$out/sebtype/run" > "$out/compare.tsv" ||
    { result FAIL compare "see $out/compare.tsv"; return 1; }
  while IFS=$'\t' read -r name label s r noise verdict; do
    if [[ $name == crashes ]]; then
      result "$( (( label == 0 )) && echo PASS || echo FAIL)" crashes "SebType's typing traces: $label keyboard restarts"
    elif [[ $verdict == "not measured" ]]; then result FAIL "vs-$name" "not measured: its phase failed or skipped"
    elif [[ $verdict == "not compared" ]]; then : # SebType's own row, in the table only
    else result "$([[ $verdict == worse ]] && echo FAIL || echo PASS)" "vs-$name" "SebType $s, $ref_pkg $r, noise $noise: $verdict"; fi
  done < "$out/compare.tsv"
  { echo "SebType next to $ref_pkg on $model: SebType's run now (RUNS=$runs), the reference's as stored in $ref"
    echo "($(sed -n 's/^measured\t\([a-z]*\)\t/\1 /p' "$ref" | paste -sd ';' | sed 's/;/; /g')). Medians; the noise is the larger spread of either side's values."
    echo
    echo "| Row | SebType | $ref_pkg | Noise | SebType is |"
    echo "|---|---|---|---|---|"
    awk -F'\t' 'NF == 6 { print "| " $2 " | " $3 " | " $4 " | " $5 " | " $6 " |" }' "$out/compare.tsv"
  } > "$out/perf.md"
  echo; cat "$out/perf.md"
  ! grep -q '^FAIL' "$results"
}

# ---- Preflight ----
mkdir -p "$out"; rm -rf "$work"; mkdir -p "$work"; : > "$results"
[[ -x $adb ]] || { echo "preflight: adb missing in $sdk"; exit 1; }
# A phone only when named (ANDROID_SERIAL): the run reinstalls SebType, which wipes what it learned there.
if [[ -n ${ANDROID_SERIAL:-} ]]; then
  [[ $("$adb" -s "$ANDROID_SERIAL" get-state 2>/dev/null) == device ]] || { echo "preflight: $ANDROID_SERIAL not connected"; exit 1; }
fi
if [[ ${1:-} == --compare && -z ${IME_PKG:-} ]]; then compare_reference; exit; fi
for x in python3 curl unzip; do command -v $x >/dev/null || { echo "preflight: $x missing"; exit 1; }; done
if [[ ! -x $tp ]]; then # Perfetto's trace processor, pinned
  mkdir -p "$(dirname "$tp")"
  curl --limit-rate 35M -fsSL -o "$tp.part" https://commondatastorage.googleapis.com/perfetto-luci-artifacts/v59.1/linux-amd64/trace_processor_shell &&
    echo "2434129a3af4dc9e2034a476f7b76447b490975213e301769310d3bd0d5d6458  $tp.part" | sha256sum -c --status &&
    chmod +x "$tp.part" && mv "$tp.part" "$tp" || { echo "preflight: can't fetch Perfetto's trace processor"; exit 1; }
fi
android/perf/build-field.sh "$work/perf-field.apk" > "$work/field-build.log" 2>&1 ||
  { echo "preflight: test field doesn't build, see $work/field-build.log"; exit 1; }
[[ ${1:-} == --english ]] && export english=1
[[ ${1:-} == --chinese ]] && export chinese=1
mode=--device; [[ ${1:-} == --compare || ${1:-} == --soak ]] && mode=$1-device
if [[ $mode == --compare-device ]]; then # another keyboard, already installed: no APK
  android/emulator.sh -P "${PERF_PRIORITY:-5}" -w 1800 -m "${PERF_LOCK_MINUTES:-30}" -n "sebtype perf.sh --compare $pkg" -- "$self" "$mode" ||
    result FAIL device "stopped early (lock timeout, no device, or a setup step failed)"
  cat "$results"; [[ -s $results ]] && ! grep -q '^FAIL' "$results"; exit
fi
if [[ $mode == --soak-device ]]; then # the keyboard as installed
  android/emulator.sh -P "${PERF_PRIORITY:-5}" -w 1800 -m $(( ${SOAK_MIN:-12} + 20 )) -n "sebtype perf.sh --soak" -- "$self" "$mode" ||
    result FAIL device "stopped early (lock timeout, no device, or a setup step failed)"
  cat "$results"; grep -q '^PASS soak:' "$results" && ! grep -q '^FAIL' "$results"; exit
fi
if [[ -z ${APK:-} ]]; then
  test_key || exit 1
  APK=$(android/build.sh release 2> "$work/build.log" | tail -1)
  [[ -f $APK ]] || { echo "preflight: release build failed, see $work/build.log"; exit 1; }
fi
APK=$(realpath "$APK"); export APK
[[ -f $APK ]] || { echo "preflight: no APK at $APK"; exit 1; }

# ---- Static: the APK ----
bt=$(ls -d "$sdk"/build-tools/* | tail -1)
"$bt/aapt2" dump resources "$APK" > "$work/resources.txt"
unzip -Zl "$APK" | awk 'NF >= 10 && $10 ~ /\// {print $6, $10}' | sort -rn | head -12 | while read -r size path; do
  # Resource shrinking renames res/ files; show the resource name instead.
  name=$(grep -B3 -F "$path" "$work/resources.txt" | grep -oE '(raw|drawable|font)/[A-Za-z0-9_]+' | tail -1)
  echo "$(( size / 1048576 )) MB ${name:-$path}"
done > "$work/apk-top.txt"
echo "size_mb=$(( $(stat -c %s "$APK") / 1048576 ))" > "$work/apk.out"
result PASS apk "$(cat "$work/apk.out")"

T=${PERF_LOCK_MINUTES:-30}
# One of SebType's emulators, or the device ANDROID_SERIAL names, under its lock (android/emulator.sh).
# A run stopped early fails, even with no device result recorded (a PERF_STOP app that came back, #353).
android/emulator.sh -P "${PERF_PRIORITY:-5}" -w 1800 -m "$T" -n "sebtype perf.sh" -- "$self" --device ||
  result FAIL device "stopped early (lock timeout, no device, a PERF_STOP app back, or install failure)"

python3 -I android/perf/table.py "$work" "$results" > "$out/perf.md"
cat "$out/perf.md"
! grep -q '^FAIL' "$results" # a SKIP (e.g. sizes without root on a phone) doesn't fail the run
