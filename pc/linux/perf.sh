#!/usr/bin/env bash
# Measures SebType's standalone Linux daemon (/usr/bin/sebtype-im, #45, #190, #789) without touching the live
# session: runs sebtype-im with and without chinese.sblm (PinyinEngine alone) in private D-Bus sessions
# (SEBTYPE_RUNS times each, default 3), and compares latency, RSS, and model cost against the stored machine
# reference (perf-reference/<machine>.tsv) and 0.3.0 model baseline (perf-baseline.tsv).
# SebType's RPM (linux/build.sh) is unpacked here.
# One line per check in ~/scratch/SebType/<issue>/pc-perf-results.txt, the table in pc-perf.md next to it.
# Exit 0 unless a check fails or SebType is worse on a row.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)

source "$here/../../tools/lib.sh"
# shellcheck source-path=SCRIPTDIR source=../../linux/versions.sh
source "$here/../../linux/versions.sh"
out=$TASK_OUT; mkdir -p "$out"
results=$out/pc-perf-results.txt; : > "$results"
table=$out/pc-perf.md
runs=${RUNS:-5}
daemon_runs=${SEBTYPE_RUNS:-3}
work=$(mktemp -d "$out/pc-perf.XXXXXX")
trap 'rm -rf "$work"' EXIT
own=$work/own

result() { echo "$1 $2${3:+: $3}" | tee -a "$results"; }
check() {
  local name=$1 t=$2; shift 2
  if timeout "$t" "$@" > "$work/$name.out" 2> "$out/pc-perf-$name.log"; then
    result PASS "$name" "$(tr '\n' ' ' < "$work/$name.out")"
  else result FAIL "$name" "see $out/pc-perf-$name.log"; fi
}
val() { sed -n "s/^$2=//p" "$work/$1.out" 2>/dev/null; }
mb() { [[ -n $1 ]] && echo "$(( $1 / 1024 )) MB"; }

# Preflight
for x in python3 bwrap rpm2cpio devq; do command -v $x >/dev/null || { echo "preflight: $x missing"; exit 1; }; done
python3 -c 'import dbus, gi' 2>/dev/null || { echo "preflight: python3-dbus or python3-gobject missing"; exit 1; }
((daemon_runs >= 2)) || { echo "preflight: SEBTYPE_RUNS must be 2 or more, to measure the noise"; exit 1; }
sebtype_unpack "$own" || { echo "preflight: linux/build.sh failed"; exit 1; }

printf '%s\n' nihongo konnichiha arigatou toukyou shinkansen watashihagakuseidesu kyouhaiitenkidesune \
  > "$work/romaji.txt"
printf '%s\n' nihao ranhou ranh lh hh zhongguo women xiexie zaijian shurufa dianhua kaihui wozhidaole meiguanxi \
  jintiantianqizenmeyang youkuaiyouhao xianzai mingtian pengyou gongzuo diannao shouji > "$work/zh-inputs.txt"

machine=${SEBTYPE_HOST%%-kde-*}
reference=$here/perf-reference/$machine.tsv
harness=$(git -C "$here" rev-parse --short HEAD)$([[ -z $(git -C "$here" status --porcelain -- . ../../tools/perf_reference.py ':!perf-reference') ]] || echo +changes)

# Without the model: hide chinese.sblm from both the unpacked tree and any system /usr/share/sebtype.
cp -al "$own" "$work/own-pinyin"; rm "$work/own-pinyin/usr/share/sebtype/chinese.sblm"
hide=(); [[ -d /usr/share/sebtype ]] && hide=(bwrap --dev-bind / / --tmpfs /usr/share/sebtype)
read -ra env_model <<<"$(sebtype_env "$own")"
read -ra env_pinyin <<<"$(sebtype_env "$work/own-pinyin")"

cat > "$work/daemon-runs.sh" <<EOF
source ${here@Q}/../../tools/lib.sh
for run in \$(seq $daemon_runs); do
  for which in sebtype sebtype-pinyin; do
    h=${work@Q}/home-\$which-\$run env=() cmd=()
    mkdir -p "\$h/config" "\$h/data"
    case \$which in
      sebtype) env=(${env_model[*]@Q}) ;;
      sebtype-pinyin) env=(${env_pinyin[*]@Q}) cmd=(${hide[*]@Q}) ;;
    esac
    private_dbus ${work@Q} -i PATH=${PATH@Q} "\${env[@]}" HOME="\$h" XDG_CONFIG_HOME="\$h/config" XDG_DATA_HOME="\$h/data" -- \
      "\${cmd[@]}" timeout 600 python3 ${here@Q}/perf-sebtype.py ${out@Q} \$which \$run ${work@Q}/zh-inputs.txt ${work@Q}/romaji.txt \
      > ${work@Q}/sebtype-\$which-\$run.out
    rc=\$?
    stop_sandbox "\$h"
    ((rc == 0)) || { echo "\$which run \$run failed, see ${out@Q}/pc-perf-sebtype-\$which-\$run.log"; exit 1; }
  done
done
EOF

lock=(devq -w 1200 -m $((daemon_runs * 6)) -n "sebtype pc perf" /tmp/agent-locks/devices/nobara-pc.lock)
[[ $SEBTYPE_HOST == *-kde-* ]] && lock=()
load_before=$(cut -d' ' -f1-3 /proc/loadavg)
check sebtype-runs $((daemon_runs * 1200 + 600)) "${lock[@]}" bash "$work/daemon-runs.sh"
load_after=$(cut -d' ' -f1-3 /proc/loadavg)

write=(); [[ ${PERF_BASELINE-} == 1 ]] && grep -q '^PASS sebtype-runs' "$results" && write=(write)
[[ ${PERF_BASELINE-} == 1 && -z ${write[*]} ]] && result FAIL perf-baseline "not written: sebtype-runs failed"

: > "$work/compare.out"
python3 -I "$here/perf-compare.py" "$work" "$daemon_runs" "$here/perf-baseline.tsv" "$reference" "$machine" \
  "$harness" "$(stat -c %s "$own/usr/share/sebtype/chinese.sblm")" "${write[@]}" \
  > "$work/compare.out" 2> "$out/pc-perf-compare.log" || result FAIL sebtype-compare "see $out/pc-perf-compare.log"

while IFS=$'\t' read -r kind name _ a b c d e f; do
  if [[ $kind == loaded ]]; then
    result "$([[ $a == yes ]] && echo PASS || echo FAIL)" sebtype-model-loaded "the model's RSS per run: $name"
  elif [[ $kind == ref ]]; then
    result "$([[ $d == worse ]] && echo FAIL || echo PASS)" "sebtype-$name" "SebType $a, reference $b, noise $c: $d"
  elif [[ $kind == noref ]]; then
    result SKIP sebtype-reference "$name"
  elif [[ $f == "no baseline" ]]; then
    result SKIP "sebtype-$name" "the model costs $c; perf-baseline.tsv has no 0.3.0 cost for $machine (PERF_BASELINE=1 writes it)"
  else result "$([[ $f == grew ]] && echo FAIL || echo PASS)" "sebtype-$name" "the model costs $c, 0.3.0 $d, noise $e: $f"; fi
done < "$work/compare.out"

{
  echo "SebType PC baseline ($SEBTYPE_HOST, $(date -I), $runs runs)"
  echo
  if grep -q $'^ref\t' "$work/compare.out"; then
    echo "SebType standalone daemon (sebtype-im) vs stored reference on $machine: medians of $daemon_runs runs; noise is the larger spread. Load average (1, 5, 15 min) before $load_before, after $load_after"
    echo
    echo "| Row | SebType | Reference | Noise | SebType is |"
    echo "|---|---|---|---|---|"
    while IFS=$'\t' read -r kind _ label a b c d _; do [[ $kind == ref ]] && echo "| $label | $a | $b | $c | $d |"; done < "$work/compare.out"
    echo
  else
    echo "SebType standalone daemon (sebtype-im) on $machine: medians of $daemon_runs runs (no stored perf-reference/$machine.tsv). Load average (1, 5, 15 min) before $load_before, after $load_after"
    echo
  fi
  echo "The 中文 model's cost: each run's value with the model less without it, the median, against 0.3.0's on $machine (perf-baseline.tsv)"
  echo
  echo "| Row | With the model | Without | The model's cost | 0.3.0 | Noise | The cost |"
  echo "|---|---|---|---|---|---|---|"
  while IFS=$'\t' read -r kind _ label a b c d e f; do [[ $kind == model ]] && echo "| $label | $a | $b | $c | $d | $e | $f |"; done < "$work/compare.out"
  echo
  echo "SebType's RSS after 中文 in its first run, by kind: anonymous (heap, model, sebtype-rt's buffers) $(mb "$(val sebtype-sebtype-1 zh_anon_kb)"), SebType dict/model mappings $(mb "$(val sebtype-sebtype-1 zh_dict_files_kb)"), libraries $(mb "$(val sebtype-sebtype-1 zh_other_files_kb)")"
} > "$table"
cat "$table"

! grep -q '^FAIL' "$results"
