#!/usr/bin/env bash
# Measures the engines of SebType's input method (#45, #190) without touching the live Fcitx5 session:
#   - Rime with rime-ice, on SebType's librime: per-key time (key, then read the menu) on a copy of the
#     Fcitx5 Rime folder, and the first deploy of SebType's Chinese data (data/rime/build.sh) with setup's patches,
#     what a new PC or an update costs: its tables come compiled, its patched schemas' prisms are built (#656);
#   - Mozc: per-key and conversion time through SebType's Mozc library, in this process as in Fcitx5, with its
#     own empty profile;
#   - SebType next to the reference keyboards (#659, Decisions #2 2026-11-29: SebType ships when it's no worse on
#     any row, within run-to-run noise): the same 中文 and 日本語 typing in a private Fcitx5 with this tree's build
#     (#655) and in one with the same build without its 中文 model (Rime alone), each in its own D-Bus session with
#     a throwaway profile, never the desktop's, FCITX_RUNS times each (default 3), in turn, under nobara-pc's lock
#     there (perf-fcitx5.py), against the reference's numbers stored for the machine: Fcitx5's Pinyin
#     (fcitx5-chinese-addons) and fcitx5-mozc, typed the same way (perf-reference/<machine>.tsv, #684). When they
#     are stale (another OS, kernel or package version, or a row measured another way) or with PERF_REFERENCE=1,
#     the reference runs in turn with SebType's, and the file is rewritten from those runs, to be committed. Like
#     for like (Decisions #2 2026-11-29, #666): 中文 key → box p50 / p95 with Rime alone, 日本語's, RSS at start,
#     RSS after 中文 and 日本語 without the model, and the first start's peak, with the model. A row is worse when
#     SebType's median is above the reference's by more than the noise: the larger spread (max - min) of SebType's
#     runs and the stored ones. The model's own cost, what it adds to the 中文 key's p50 / p95, to the RSS after 中文 and
#     日本語 and to Fcitx5's CPU time while 中文 is typed (each run's with less without), is compared with
#     0.3.0's on the same machine (perf-baseline.tsv): it grew when it is above by more than the larger noise
#     of the two. PERF_BASELINE=1 writes this run's in, after a whole batch with the model loaded in each run.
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
fcitx_runs=${FCITX_RUNS:-3}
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
[[ -z ${RIME_DIR-} || -f $rime_dir/rime_ice.schema.yaml ]] || { echo "preflight: no rime-ice in $RIME_DIR"; exit 1; }
python3 -c 'import dbus, gi' 2>/dev/null || { echo "preflight: python3-dbus or python3-gobject missing"; exit 1; }
# One run has no noise: any difference would be a verdict.
((fcitx_runs >= 2)) || { echo "preflight: FCITX_RUNS must be 2 or more, to measure the noise"; exit 1; }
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

# An account never set up (a kde-emu session's) types on SebType's data with setup's patches.
if [[ -f $rime_dir/rime_ice.schema.yaml ]]; then cp -a "$rime_dir" "$work/rime"; else rime_folder "$rime_data" "$work/rime"; fi
check rime-keys 300 "${own_rime[@]}" "$work/perf-rime" /usr/share/rime-data "$work/rime" rime_ice "$runs" < "$work/pinyin.txt"
# The user's own folder holds no dictionary sources (SebType's data ships them compiled): without its build/, a
# deploy of it compiled nothing and passed in 53 ms (#656). The cap keeps a deploy from pushing the desktop into swap.
rime_folder "$rime_data" "$work/deploy"; touch "$work/deploy.start"
check rime-deploy 600 systemd-run --user --scope -q -p MemoryMax=3G \
  "${own_rime[@]}" "$work/perf-rime" /usr/share/rime-data "$work/deploy" rime_ice 1 < "$work/pinyin.txt"
# The tables come in the zip; setup's patches, all in rime_ice.custom.yaml, change rime_ice's schema alone. A
# patch in default.custom.yaml goes into every schema, and the deploy rebuilt all four prisms (#666).
built=$(find "$work/deploy/build" -name '*.prism.bin' -newer "$work/deploy.start" -printf '%f\n' | sort | xargs)
if [[ $built == rime_ice.prism.bin ]]; then result PASS rime-deploy-builds "built $built"
elif [[ -z $built ]]; then result FAIL rime-deploy-builds "the deploy built no prism for rime_ice: it measured nothing"
else result FAIL rime-deploy-builds "the deploy built more than rime_ice's prism (a patch every schema gets? #666): $built"; fi
check mozc-keys 120 python3 -I "$here/perf-mozc.py" "$mozc_lib" "$work/mozc-profile" "$runs" < "$work/romaji.txt"

# SebType, SebType without its 中文 model, and the reference in private Fcitx5s: the desktop's may run another
# version, or none (#655). Each run has its own profile, so each SebType run's first start deploys Rime. On
# nobara-pc the runs take its lock, as a first start fills the CPU while Rime deploys, and timings want the
# machine quiet; a kde-emu session on yanglab16 has its own desktop and takes none (device-testing skill).
printf '%s\n' nihao ranhou ranh lh hh zhongguo women xiexie zaijian shurufa dianhua kaihui wozhidaole meiguanxi \
  jintiantianqizenmeyang youkuaiyouhao xianzai mingtian pengyou gongzuo diannao shouji > "$work/zh-inputs.txt"
# The reference only when its stored numbers can't be compared with
machine=${SEBTYPE_HOST%%-kde-*}  # a kde-emu session runs on its host's hardware
reference=$here/perf-reference/$machine.tsv
os="$(. /etc/os-release && echo "$PRETTY_NAME"), kernel $(uname -r)"
keyboards=$(rpm -q fcitx5 fcitx5-chinese-addons fcitx5-mozc | paste -sd ' ')
# A reference measured with uncommitted harness changes says so
harness=$(git -C "$here" rev-parse --short HEAD)$([[ -z $(git -C "$here" status --porcelain -- . ../../tools/perf_reference.py ':!perf-reference') ]] || echo +changes)
stale=$(python3 -I "$here/perf-compare.py" stale "$reference" "$machine" "$os" "$keyboards")
[[ ${PERF_REFERENCE-} == 1 ]] && stale=${stale:-PERF_REFERENCE=1}
variants="sebtype sebtype-rime${stale:+ reference}"
[[ -n $stale ]] && echo "measuring the reference keyboards too: ${stale//$'\n'/; }"
for run in $(seq "$fcitx_runs"); do
  for which in sebtype sebtype-rime; do
    fcitx5_profile "$work/home-$which-$run/config/fcitx5/profile" sebtype
    rime_folder "$rime_data" "$work/home-$which-$run/data/fcitx5/rime"
  done
  fcitx5_profile "$work/home-reference-$run/config/fcitx5/profile" pinyin mozc
done
# Without the model: the add-on finds none in XDG's data folders (linux/src/sebtype.cpp's chineseModel), in a
# copy of the build without it, with an installed SebType's hidden.
cp -al "$own" "$work/own-rime"; rm "$work/own-rime/usr/share/sebtype/chinese.gguf"
hide=(); [[ -d /usr/share/sebtype ]] && hide=(bwrap --dev-bind / / --tmpfs /usr/share/sebtype)
read -ra env_model <<<"$(sebtype_env "$own")"
read -ra env_rime <<<"$(sebtype_env "$work/own-rime")"
cat > "$work/fcitx5-runs.sh" <<EOF
source ${here@Q}/../../tools/lib.sh
for run in \$(seq $fcitx_runs); do
  for which in $variants; do
    h=${work@Q}/home-\$which-\$run env=() cmd=()
    case \$which in
      sebtype) env=(${env_model[*]@Q}) ;;
      sebtype-rime) env=(${env_rime[*]@Q}) cmd=(${hide[*]@Q}) ;;
    esac
    private_dbus ${work@Q} -i PATH=${PATH@Q} "\${env[@]}" HOME="\$h" XDG_CONFIG_HOME="\$h/config" XDG_DATA_HOME="\$h/data" -- \
      "\${cmd[@]}" timeout 600 python3 ${here@Q}/perf-fcitx5.py ${out@Q} \$which \$run ${work@Q}/zh-inputs.txt ${work@Q}/romaji.txt \
      > ${work@Q}/fcitx5-\$which-\$run.out
    rc=\$?
    stop_sandbox "\$h"
    ((rc == 0)) || { echo "\$which run \$run failed, see ${out@Q}/pc-perf-fcitx5-\$which-\$run.log"; exit 1; }
  done
done
EOF
lock=(devq -w 1200 -m $((fcitx_runs * 6)) -n "sebtype pc perf fcitx5 vs reference" /tmp/agent-locks/devices/nobara-pc.lock)
[[ $SEBTYPE_HOST == *-kde-* ]] && lock=()
load_before=$(cut -d' ' -f1-3 /proc/loadavg)
check fcitx5-runs $((fcitx_runs * 1800 + 1200)) "${lock[@]}" bash "$work/fcitx5-runs.sh"
load_after=$(cut -d' ' -f1-3 /proc/loadavg)
# The baseline only from a whole batch of runs.
write=(); [[ ${PERF_BASELINE-} == 1 ]] && grep -q '^PASS fcitx5-runs' "$results" && write=(write)
[[ ${PERF_BASELINE-} == 1 && -z ${write[*]} ]] && result FAIL perf-baseline "not written: the Fcitx5 runs failed"
# A stale reference is stored only from a whole batch of runs, and never compared with
measured=(); : > "$work/compare.out"
if [[ -n $stale ]]; then
  if grep -q '^PASS fcitx5-runs' "$results"; then
    measured=(measured)
  else result FAIL fcitx5-reference "stale (${stale//$'\n'/; }) and not measured: the Fcitx5 runs failed"; fi
fi
[[ -n $stale && -z ${measured[*]} ]] ||
  python3 -I "$here/perf-compare.py" "$work" "$fcitx_runs" "$here/perf-baseline.tsv" "$reference" "$machine" "$os" \
    "$keyboards" "$harness" "$(stat -c %s "$own/usr/share/sebtype/chinese.gguf")" "${write[@]}" "${measured[@]}" \
    > "$work/compare.out" 2> "$out/pc-perf-compare.log" || result FAIL fcitx5-compare "see $out/pc-perf-compare.log"
# perf-compare.py writes the file before it compares: its last line means it did
if [[ -n ${measured[*]} ]] && grep -q '^loaded' "$work/compare.out"; then
  result PASS fcitx5-reference "measured (${stale//$'\n'/; }); $reference rewritten: commit it"
elif [[ -n ${measured[*]} ]]; then result FAIL fcitx5-reference "measured, but not written: see $out/pc-perf-compare.log"; fi
while IFS=$'\t' read -r kind name _ a b c d e f; do
  if [[ $kind == loaded ]]; then
    # Without the model the model rows below would pass on a cost of about 0.
    result "$([[ $a == yes ]] && echo PASS || echo FAIL)" fcitx5-model-loaded "the model's RSS per run: $name"
  elif [[ $kind == ref ]]; then
    result "$([[ $d == worse ]] && echo FAIL || echo PASS)" "fcitx5-$name" "SebType $a, reference $b, noise $c: $d"
  elif [[ $f == "no baseline" ]]; then
    result SKIP "fcitx5-$name" "the model costs $c; perf-baseline.tsv has no 0.3.0 cost for $machine (PERF_BASELINE=1 writes it)"
  else result "$([[ $f == grew ]] && echo FAIL || echo PASS)" "fcitx5-$name" "the model costs $c, 0.3.0 $d, noise $e: $f"; fi
done < "$work/compare.out"

{
  echo "SebType PC baseline ($SEBTYPE_HOST, $(date -I), $runs runs; Rime keys from $(val rime-keys keys) keystrokes)"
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
  echo "SebType next to the reference (Fcitx5's Pinyin and fcitx5-mozc) in private Fcitx5s on $machine: medians of $fcitx_runs runs of SebType and of the reference's runs in ${reference#"$here/"} ($(sed -n 's/^measured\t\([a-z]*\)\t/\1 /p' "$reference" 2>/dev/null | paste -sd ';' | sed 's/;/; /g')); noise is the larger spread of either's runs. Load average (1, 5, 15 min) before the runs $load_before, after $load_after"
  echo
  echo "| Row | SebType | Reference | Noise | SebType is |"
  echo "|---|---|---|---|---|"
  while IFS=$'\t' read -r kind _ label a b c d _; do [[ $kind == ref ]] && echo "| $label | $a | $b | $c | $d |"; done < "$work/compare.out"
  echo
  echo "The 中文 model's cost: each run's value with the model less without it, the median, against 0.3.0's on $machine (perf-baseline.tsv)"
  echo
  echo "| Row | With the model | Without | The model's cost | 0.3.0 | Noise | The cost |"
  echo "|---|---|---|---|---|---|---|"
  while IFS=$'\t' read -r kind _ label a b c d e f; do [[ $kind == model ]] && echo "| $label | $a | $b | $c | $d | $e | $f |"; done < "$work/compare.out"
  echo
  echo "SebType's RSS after 中文 in its first run, by kind: anonymous (heap, model, llama.cpp's buffers) $(mb "$(val fcitx5-sebtype-1 zh_anon_kb)"), Rime's mapped files $(mb "$(val fcitx5-sebtype-1 zh_rime_files_kb)"), libraries $(mb "$(val fcitx5-sebtype-1 zh_other_files_kb)")"
} > "$table"
cat "$table"

! grep -q '^FAIL' "$results"
