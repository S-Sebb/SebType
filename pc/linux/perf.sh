#!/usr/bin/env bash
# Measures the engines of SebType's input method (#45, #190) without touching the live Fcitx5 session:
#   - Rime with rime-ice, on SebType's librime: per-key time (key, then read the menu) on a copy of the
#     Fcitx5 Rime folder, and the first deploy of SebType's Chinese data (data/rime/build.sh) with setup's patches,
#     what a new PC or an update costs: its tables come compiled, its patched schemas' prisms are built (#656);
#   - Mozc: per-key and conversion time through SebType's Mozc library, in this process as in Fcitx5, with its
#     own empty profile;
#   - SebType next to the reference keyboards (#659, Decisions #2 2026-11-29: SebType ships when it's no worse on
#     any row, within run-to-run noise): the same 中文 and 日本語 typing in a private Fcitx5 with this tree's build
#     (#655) and in one with Fcitx5's Pinyin (fcitx5-chinese-addons) and fcitx5-mozc, each in its own D-Bus
#     session with a throwaway profile, never the desktop's, FCITX_RUNS times each (default 3), in turn, under
#     nobara-pc's lock (perf-fcitx5.py): key → box p50 / p95 per language, RSS at start, after 中文 and after
#     日本語 too, and the first start's peak. A row is worse when SebType's median is above the reference's by
#     more than the noise: the larger spread (max - min) of either keyboard's runs.
# SebType's builds (linux/build.sh, build-librime.sh) are unpacked here, librime mounted over Fedora's with
# bwrap for perf-rime alone, as compare.sh does.
# One line per check in ~/scratch/SebType/<issue>/pc-perf-results.txt, the table in pc-perf.md next to it.
# Exit 0 unless a check fails or SebType is worse on a row. RUNS (default 5) repeats the engines' typing sets.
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
[[ -f /usr/share/fcitx5/addon/pinyin.conf && -f /usr/share/fcitx5/addon/mozc.conf ]] ||
  { echo "preflight: the reference keyboards are missing: sudo dnf install fcitx5-chinese-addons fcitx5-mozc"; exit 1; }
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

# SebType and the reference in private Fcitx5s: the desktop's may run another version, or none (#655). Each
# run has its own profile, so each SebType run's first start deploys Rime. The runs take nobara-pc's lock, as
# a first start fills the CPU while Rime deploys, and timings want the machine quiet.
fcitx_runs=${FCITX_RUNS:-3}
printf '%s\n' nihao ranhou ranh lh hh zhongguo women xiexie zaijian shurufa dianhua kaihui wozhidaole meiguanxi \
  jintiantianqizenmeyang youkuaiyouhao xianzai mingtian pengyou gongzuo diannao shouji > "$work/zh-inputs.txt"
profile() { # home, input methods...: Fcitx5's one group with them, the first its default
  local i=0 im
  mkdir -p "$1/config/fcitx5"
  { printf '[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=%s\n\n' "$2"; shift
    for im in "$@"; do printf '[Groups/0/Items/%d]\nName=%s\nLayout=\n\n' $((i++)) "$im"; done
    printf '[GroupOrder]\n0=Default\n'; } > "$1/config/fcitx5/profile"
}
for run in $(seq "$fcitx_runs"); do
  profile "$work/home-sebtype-$run" sebtype; rime_folder "$work/home-sebtype-$run/data/fcitx5/rime"
  profile "$work/home-reference-$run" pinyin mozc
done
read -ra env <<<"$(sebtype_env "$own")"
cat > "$work/fcitx5-runs.sh" <<EOF
source ${here@Q}/../../tools/lib.sh
for run in \$(seq $fcitx_runs); do
  for which in sebtype reference; do
    h=${work@Q}/home-\$which-\$run env=()
    [[ \$which == sebtype ]] && env=(${env[*]@Q})
    private_dbus ${work@Q} -i PATH=${PATH@Q} "\${env[@]}" HOME="\$h" XDG_CONFIG_HOME="\$h/config" XDG_DATA_HOME="\$h/data" -- \
      timeout 600 python3 ${here@Q}/perf-fcitx5.py ${out@Q} \$which \$run ${work@Q}/zh-inputs.txt ${work@Q}/romaji.txt \
      > ${work@Q}/fcitx5-\$which-\$run.out
    rc=\$?
    stop_sandbox "\$h"
    ((rc == 0)) || { echo "\$which run \$run failed, see ${out@Q}/pc-perf-fcitx5-\$which-\$run.log"; exit 1; }
  done
done
EOF
check fcitx5-runs $((fcitx_runs * 1200 + 1200)) devq -w 1200 -m $((fcitx_runs * 4)) -n "sebtype pc perf fcitx5 vs reference" \
  /tmp/agent-locks/devices/nobara-pc.lock bash "$work/fcitx5-runs.sh"
# Each row: the medians of the runs' values; worse when SebType's is above the reference's by more than the noise.
python3 -I - "$work" "$fcitx_runs" > "$work/compare.out" 2> "$out/pc-perf-compare.log" <<'PY' || result FAIL fcitx5-compare "see $out/pc-perf-compare.log"
import statistics
import sys

work, runs = sys.argv[1], int(sys.argv[2])


def load(which, run):
    return dict(line.strip().split("=", 1) for line in open(f"{work}/fcitx5-{which}-{run}.out") if "=" in line)


def pct(keys, p):
    v = sorted(int(x) for x in keys.split(","))
    return v[min(len(v) - 1, round(p * (len(v) - 1)))]


data = {w: [load(w, r) for r in range(1, runs + 1)] for w in ("sebtype", "reference")}
rows = [  # name, label, unit, a run's value
    ("zh-key-p50", "中文 key → box, p50", "ms", lambda d: pct(d["zh_keys_us"], 0.5) / 1000),
    ("zh-key-p95", "中文 key → box, p95", "ms", lambda d: pct(d["zh_keys_us"], 0.95) / 1000),
    ("ja-key-p50", "日本語 key → box, p50", "ms", lambda d: pct(d["ja_keys_us"], 0.5) / 1000),
    ("ja-key-p95", "日本語 key → box, p95", "ms", lambda d: pct(d["ja_keys_us"], 0.95) / 1000),
    ("rss-start", "RSS at start", "MB", lambda d: int(d["start_rss_kb"]) / 1024),
    ("rss-zh", "RSS after 中文", "MB", lambda d: int(d["zh_rss_kb"]) / 1024),
    ("rss-zh-ja", "RSS after 中文 and 日本語", "MB", lambda d: int(d["ja_rss_kb"]) / 1024),
    ("rss-first-peak", "Peak RSS, first start", "MB", lambda d: int(d["first_hwm_kb"]) / 1024),
]
for name, label, unit, value in rows:
    s, r = ([value(d) for d in data[w]] for w in ("sebtype", "reference"))
    noise = max(max(s) - min(s), max(r) - min(r))
    ms, mr = statistics.median(s), statistics.median(r)
    verdict = "worse" if ms > mr + noise else "better" if ms < mr - noise else "same"
    print(f"{name}\t{label}\t{ms:.1f} {unit}\t{mr:.1f} {unit}\t±{noise:.1f} {unit}\t{verdict}")
PY
while IFS=$'\t' read -r name _ s r noise verdict; do
  result "$([[ $verdict == worse ]] && echo FAIL || echo PASS)" "fcitx5-$name" "SebType $s, reference $r, noise $noise: $verdict"
done < "$work/compare.out"

{
  echo "SebType PC baseline ($(hostname), $(date -I), $runs runs; Rime keys from $(val rime-keys keys) keystrokes)"
  echo
  echo "| Metric | Value |"
  echo "|---|---|"
  echo "| Rime (rime-ice) key → candidates, all keys, median / p95 / max | $(ms "$(val rime-keys key_p50_us)") / $(ms "$(val rime-keys key_p95_us)") / $(ms "$(val rime-keys key_max_us)") |"
  echo "| Rime p95, warm (passes after the first) / cold (first pass) | $(ms "$(val rime-keys warm_p95_us)") / $(ms "$(val rime-keys cold_p95_us)") |"
  echo "| Rime keys over 10 ms, per pass | $(val rime-keys slow_keys_per_pass) |"
  echo "| Rime first key after start | $(ms "$(val rime-keys first_key_us)") |"
  echo "| Rime start (deploy check, built) / session | $(val rime-keys deploy_ms) ms / $(val rime-keys session_ms) ms |"
  echo "| Rime first deploy of SebType's data with setup's patches (builds: $built) | $(val rime-deploy deploy_ms) ms, peak RSS $(mb "$(val rime-deploy peak_rss_kb)"), RSS after $(mb "$(val rime-deploy rss_kb)") |"
  echo "| Rime RSS after typing (built) | $(mb "$(val rime-keys rss_kb)") |"
  echo "| Mozc key → suggestions, median / p95 / max | $(val mozc-keys key_p50_ms) / $(val mozc-keys key_p95_ms) / $(val mozc-keys key_max_ms) ms |"
  echo "| Mozc Space → conversion, median / p95 / max | $(val mozc-keys convert_p50_ms) / $(val mozc-keys convert_p95_ms) / $(val mozc-keys convert_max_ms) ms |"
  echo "| Mozc start (empty profile) / RSS of Python with it | $(val mozc-keys start_ms) ms / $(mb "$(val mozc-keys rss_kb)") |"
  echo
  echo "SebType next to the reference (Fcitx5's Pinyin and fcitx5-mozc) in private Fcitx5s: medians of $fcitx_runs runs each; noise is the larger spread of either's runs"
  echo
  echo "| Row | SebType | Reference | Noise | SebType is |"
  echo "|---|---|---|---|---|"
  while IFS=$'\t' read -r _ label s r noise verdict; do echo "| $label | $s | $r | $noise | $verdict |"; done < "$work/compare.out"
  echo
  echo "SebType's RSS after 中文 in its first run, by kind: anonymous (heap, model, llama.cpp's buffers) $(mb "$(val fcitx5-sebtype-1 zh_anon_kb)"), Rime's mapped files $(mb "$(val fcitx5-sebtype-1 zh_rime_files_kb)"), libraries $(mb "$(val fcitx5-sebtype-1 zh_other_files_kb)")"
} > "$table"
cat "$table"

! grep -q '^FAIL' "$results"
