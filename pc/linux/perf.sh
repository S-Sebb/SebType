#!/usr/bin/env bash
# Measures the engines of SebType's input method (#45, #190) without touching the live Fcitx5 session:
#   - Rime with rime-ice, on SebType's librime: per-key time (key, then read the menu) on a copy of the
#     Fcitx5 Rime folder, and the first deploy of SebType's Chinese data (data/rime/build.sh) with setup's patches,
#     what a new PC or an update costs: its tables come compiled, its patched schemas' prisms are built (#656);
#   - Mozc: per-key and conversion time through SebType's Mozc library, in this process as in Fcitx5, with its
#     own empty profile;
#   - memory of a private Fcitx5 running this tree's build (#655), in its own D-Bus session with a throwaway
#     profile and that Chinese data, never the desktop's: its first start (Rime deploys) and its second, after
#     中文 typing with the model and after 日本語 (perf-fcitx5.py), under nobara-pc's lock.
# SebType's builds (linux/build.sh, build-librime.sh) are unpacked here, librime mounted over Fedora's with
# bwrap for perf-rime alone, as compare.sh does.
# One line per check in ~/scratch/SebType/<issue>/pc-perf-results.txt, the table in pc-perf.md next to it.
# Exit 0 unless a check fails. RUNS (default 5) repeats each typing set.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)

source "$here/../../tools/lib.sh"
# shellcheck source-path=SCRIPTDIR source=../../linux/versions.sh
source "$here/../../linux/versions.sh"
out=$TASK_OUT; mkdir -p "$out"
results=$out/pc-perf-results.txt; : > "$results"
table=$out/pc-perf.md
runs=${RUNS:-5}
rime_dir=${RIME_DIR:-$HOME/.local/share/fcitx5/rime}
librime=/usr/lib64/librime.so.1
# The copy holds the user's learned words: it stays in a private temp dir, removed on exit.
work=$(mktemp -d "$out/pc-perf.XXXXXX")
trap 'rm -rf "$work"' EXIT
own=$work/own mozc_lib=$work/own/usr/lib64/sebtype/libsebtype-mozc.so

result() { echo "$1 $2${3:+: $3}" | tee -a "$results"; }
check() { # name timeout command...: PASS with the command's key=value output, or FAIL with its log
  local name=$1 t=$2; shift 2
  if timeout "$t" "$@" > "$work/$name.out" 2> "$out/pc-perf-$name.log"; then
    result PASS "$name" "$(tr '\n' ' ' < "$work/$name.out")"
  else result FAIL "$name" "see $out/pc-perf-$name.log"; fi
}
val() { sed -n "s/^$2=//p" "$work/$1.out" 2>/dev/null; } # check key -> value
ms() { if [[ -n $1 ]]; then awk -v u="$1" 'BEGIN { printf "%.1f ms", u / 1000 }'; else echo –; fi; }
mb() { [[ -n $1 ]] && echo "$(( $1 / 1024 )) MB"; }

# Preflight
for x in gcc python3 bwrap rpm2cpio unzip fcitx5 devq; do command -v $x >/dev/null || { echo "preflight: $x missing"; exit 1; }; done
[[ -f $librime ]] || { echo "preflight: $librime missing (install librime)"; exit 1; }
[[ -f $rime_dir/rime_ice.schema.yaml ]] || { echo "preflight: no rime-ice in $rime_dir (set RIME_DIR)"; exit 1; }
python3 -c 'import dbus, gi' 2>/dev/null || { echo "preflight: python3-dbus or python3-gobject missing"; exit 1; }
rime_data=$("$here/../../tools/build.sh" 10 "rime data for pc perf" data/rime/build.sh 2>> "$out/pc-perf-build.log" | tail -1)
[[ -f $rime_data ]] || { echo "preflight: data/rime/build.sh failed, see $out/pc-perf-build.log"; exit 1; }
sebtype_unpack "$own" || { echo "preflight: linux/build.sh failed"; exit 1; }
librime_unpack "$own" || { echo "preflight: linux/build-librime.sh failed"; exit 1; }
read -ra mounts <<<"$(librime_mounts "$own")"
own_rime=(bwrap --dev-bind / / "${mounts[@]}")
gcc -O2 -I"$here/../../engines/librime/src" -o "$work/perf-rime" "$here/perf-rime.c" "$librime" -ldl 2> "$out/pc-perf-build.log" ||
  { echo "preflight: perf-rime.c doesn't build, see $out/pc-perf-build.log"; exit 1; }

# Generic phrases only: abbreviations (ranh, lh), words and a long sentence.
printf '%s\n' nihao ranhou ranh lh zhongguo women xiexie zaijian shurufa dianhua kaihui wozhidaole \
  meiguanxi jintiantianqizenmeyang > "$work/pinyin.txt"
printf '%s\n' nihongo konnichiha arigatou toukyou shinkansen watashihagakuseidesu kyouhaiitenkidesune \
  > "$work/romaji.txt"

cp -a "$rime_dir" "$work/rime"
check rime-keys 300 "${own_rime[@]}" "$work/perf-rime" /usr/share/rime-data "$work/rime" rime_ice "$runs" < "$work/pinyin.txt"
# The budget (Decisions #2, 2026-11-24): p95 ≤ 16 ms over every key, the cold first pass included, as perf-rime.ps1.
p95=$(val rime-keys key_p95_us)
if [[ -z $p95 ]]; then result FAIL rime-p95-under-16ms "perf-rime printed no key_p95_us"
else
  result "$( ((p95 <= 16000)) && echo PASS || echo FAIL)" rime-p95-under-16ms "$(awk -v u="$p95" 'BEGIN { printf "p95 %.3f ms", u / 1000 }') over all keys; p95 warm $(ms "$(val rime-keys warm_p95_us)"), cold $(ms "$(val rime-keys cold_p95_us)"); keys over 10 ms per pass $(val rime-keys slow_keys_per_pass)"
fi
rime_folder() { # dir: SebType's Chinese data as setup installs it, with its patches (pc/configurator/test.sh's sandbox)
  mkdir -p "$1"
  unzip -q "$rime_data" -d "$1"
  printf 'patch:\n  sebtype_typo/keyboard: pc\n' > "$1/rime_ice.custom.yaml"
  printf 'patch:\n  menu/page_size: 6\n' > "$1/default.custom.yaml"
}
# The user's own folder holds no dictionary sources (SebType's data ships them compiled): without its build/, a
# deploy of it compiled nothing and passed in 53 ms (#656). The cap keeps a deploy from pushing the desktop into swap.
rime_folder "$work/deploy"; touch "$work/deploy.start"
check rime-deploy 600 systemd-run --user --scope -q -p MemoryMax=3G \
  "${own_rime[@]}" "$work/perf-rime" /usr/share/rime-data "$work/deploy" rime_ice 1 < "$work/pinyin.txt"
built=$(find "$work/deploy/build" -name '*.prism.bin' -newer "$work/deploy.start" -printf '%f\n' | sort | xargs)
if [[ $built == *rime_ice.prism.bin* && -f $work/deploy/build/rime_ice.table.bin ]]; then
  result PASS rime-deploy-builds "built $built"
else result FAIL rime-deploy-builds "the deploy built no prism for rime_ice: it measured nothing (built: ${built:-none})"; fi
check mozc-keys 120 python3 -I "$here/perf-mozc.py" "$mozc_lib" "$work/mozc-profile" "$runs" < "$work/romaji.txt"

# A private Fcitx5 with this tree's build: the desktop's may run another version, or none (#655). It takes
# nobara-pc's lock, as its first start fills the CPU while Rime deploys; devq runs a program, so private_dbus
# and stop_sandbox go in with their definitions.
h=$work/fcitx5-home
mkdir -p "$h/config/fcitx5"
rime_folder "$h/data/fcitx5/rime"
printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=sebtype\n\n[Groups/0/Items/0]\nName=sebtype\nLayout=\n\n[GroupOrder]\n0=Default\n' \
  > "$h/config/fcitx5/profile"
printf '%s\n' nihao ranhou ranh lh hh zhongguo women xiexie zaijian shurufa dianhua kaihui wozhidaole meiguanxi \
  jintiantianqizenmeyang youkuaiyouhao xianzai mingtian pengyou gongzuo diannao shouji > "$work/zh-inputs.txt"
read -ra env <<<"$(sebtype_env "$own")"
session="$(declare -f private_dbus in_sandbox stop_sandbox); private_dbus ${work@Q} -i PATH=${PATH@Q} ${env[*]@Q} \
  HOME=${h@Q} XDG_CONFIG_HOME=${h@Q}/config XDG_DATA_HOME=${h@Q}/data -- \
  python3 ${here@Q}/perf-fcitx5.py ${out@Q} ${work@Q}/zh-inputs.txt ${work@Q}/romaji.txt; rc=\$?; stop_sandbox ${h@Q}; exit \$rc"
check fcitx5-memory 1500 devq -w 1200 -m 8 -n "sebtype pc perf fcitx5 memory" /tmp/agent-locks/devices/nobara-pc.lock bash -c "$session"
# The budget (Decisions #2, 2026-11-20): Fcitx5 RSS after typing ≤ 60 MB, here after 中文 with the model.
rss=$(val fcitx5-memory zh_rss_kb)
if [[ -z $rss ]]; then result FAIL fcitx5-rss-under-60mb "perf-fcitx5.py printed no zh_rss_kb"
else result "$( ((rss <= 60 * 1024)) && echo PASS || echo FAIL)" fcitx5-rss-under-60mb "$(mb "$rss") after 中文"; fi

{
  echo "SebType PC baseline ($(hostname), $(date -I), $runs runs; Rime keys from $(val rime-keys keys) keystrokes)"
  echo
  echo "| Metric | Value |"
  echo "|---|---|"
  echo "| Rime (rime-ice) key → candidates, all keys (the budget), median / p95 / max | $(ms "$(val rime-keys key_p50_us)") / $(ms "$(val rime-keys key_p95_us)") / $(ms "$(val rime-keys key_max_us)") |"
  echo "| Rime p95, warm (passes after the first) / cold (first pass) | $(ms "$(val rime-keys warm_p95_us)") / $(ms "$(val rime-keys cold_p95_us)") |"
  echo "| Rime keys over 10 ms, per pass | $(val rime-keys slow_keys_per_pass) |"
  echo "| Rime first key after start | $(ms "$(val rime-keys first_key_us)") |"
  echo "| Rime start (deploy check, built) / session | $(val rime-keys deploy_ms) ms / $(val rime-keys session_ms) ms |"
  echo "| Rime first deploy of SebType's data with setup's patches (builds: $built) | $(val rime-deploy deploy_ms) ms, peak RSS $(mb "$(val rime-deploy peak_rss_kb)"), RSS after $(mb "$(val rime-deploy rss_kb)") |"
  echo "| Rime RSS after typing (built) | $(mb "$(val rime-keys rss_kb)") |"
  echo "| Mozc key → suggestions, median / p95 / max | $(val mozc-keys key_p50_ms) / $(val mozc-keys key_p95_ms) / $(val mozc-keys key_max_ms) ms |"
  echo "| Mozc Space → conversion, median / p95 / max | $(val mozc-keys convert_p50_ms) / $(val mozc-keys convert_p95_ms) / $(val mozc-keys convert_max_ms) ms |"
  echo "| Mozc start (empty profile) / RSS of Python with it | $(val mozc-keys start_ms) ms / $(mb "$(val mozc-keys rss_kb)") |"
  echo "| Private Fcitx5 RSS: first start (Rime deploys) after 中文, its peak | $(mb "$(val fcitx5-memory first_zh_rss_kb)"), peak $(mb "$(val fcitx5-memory first_zh_hwm_kb)") |"
  echo "| Private Fcitx5 RSS: start / after 中文 (the budget) / after 日本語 too | $(mb "$(val fcitx5-memory start_rss_kb)") / $(mb "$(val fcitx5-memory zh_rss_kb)") / $(mb "$(val fcitx5-memory ja_rss_kb)") |"
  echo "| Its RSS after 中文: anonymous (heap, model, llama.cpp's buffers) / Rime's mapped files / libraries | $(mb "$(val fcitx5-memory zh_anon_kb)") / $(mb "$(val fcitx5-memory zh_rime_files_kb)") / $(mb "$(val fcitx5-memory zh_other_files_kb)") |"
} > "$table"
cat "$table"

! grep -q '^FAIL' "$results"
