#!/usr/bin/env bash
# The Chinese harness (#259, #564): runs PinyinEngine alone (core/'s PinyinEngine on data/chinese/zh.dict),
# PinyinEngine re-ranked by SebType's Chinese model (tools/chinese-lm), and the keyboard's own code
# (core/src/chinese.cpp around PinyinEngine, #264) on the sets in sets/, twice, checks that the two runs agree
# and that the keyboard's 中文 passes the quality bar against the same code with the reference model, run beside
# it (score.py --bar, #557).
#
#   [SEBTYPE_ZH_MODEL=PATH] [SEBTYPE_ZH_REF=REV] [SEBTYPE_ZH_OPTIONS="rerank=4 rankWeight=1.5"] \
#     [SEBTYPE_ZH_GEN_OPTIONS="generate=2 generatedRank=2"] android/test/chinese-lm/run.sh
#
# PATH is a GGUF file, by default the shipped engines/sebtype-lm/chinese.gguf; the options are zhbench's model
# stack's. The reference is engines/sebtype-lm/chinese.gguf at REV, by default origin/main: the model the
# default branch ships. With SEBTYPE_ZH_GEN_OPTIONS, a third stack runs the model with both sets of options.
# One line per check in ~/scratch/SebType/<issue>/test-chinese-lm-results.txt, the table
# (docs/experiments/2026-11-16-chinese-lm.md's) in chinese/table.md next to it, logs in chinese/run1/ and run2/.
# Exit 0 only if all pass. It runs only on yanglab16 (bench.sh).
set -uo pipefail
cd "$(dirname "$0")/../../.."
source tools/lib.sh

here=android/test/chinese-lm
out=$TASK_OUT
results=$out/test-chinese-lm-results.txt
mkdir -p "$out/chinese"; : > "$results"
result() { echo "$1 $2${3:+: $3}" | tee -a "$results"; }

for s in sent-chat sent-news long-chat long-news long-typo-chat long-typo-news fuzzy-chat fuzzy-news abbr-chat abbr-news partial-chat partial-news typo slips variants exact-protect fuzzy-exact three-syl next-chat next-news; do
  [[ -s $here/sets/$s.tsv ]] || { echo "preflight: $here/sets/$s.tsv missing (make_sets.py makes it)"; exit 1; }
done

model=${SEBTYPE_ZH_MODEL:-engines/sebtype-lm/chinese.gguf}
ref_rev=${SEBTYPE_ZH_REF:-origin/main}
ref=$out/chinese/reference.gguf
git show "$ref_rev:engines/sebtype-lm/chinese.gguf" > "$ref" ||
  { echo "preflight: no reference model at $ref_rev"; exit 1; }
ref_beam=$(git show "$ref_rev:core/src/chinese.cpp" | sed -n 's/.*kBeam = \([0-9][0-9]*\).*/\1/p' | head -1)
[[ $ref_beam ]] || { echo "preflight: could not read kBeam at $ref_rev"; exit 1; }
read -ra options <<< "${SEBTYPE_ZH_OPTIONS:-}"
read -ra gen <<< "${SEBTYPE_ZH_GEN_OPTIONS:-}"
((${#gen[@]})) && options+=(-- "${gen[@]}")
bench() { # timeout: the build lock's wait (3 h for its 120 minutes) and the run
  CHINESE_CORE=1 CHINESE_REF=$ref CHINESE_REF_BEAM=$ref_beam timeout 18000 $here/bench.sh "$1" $model "${options[@]}"
}
for run in run1 run2; do
  if bench $run > "$out/chinese/$run.log" 2>&1 && [[ -s $out/chinese/$run/summary.json ]]; then
    result PASS "$run" "$out/chinese/$run/summary.json"
  else
    result FAIL "$run" "see $out/chinese/$run.log"
  fi
done

s1=$out/chinese/run1/summary.json s2=$out/chinese/run2/summary.json
if [[ -s $s1 && -s $s2 ]]; then
  if python3 -I $here/score.py --compare "$s1" "$s2" > "$out/chinese/compare.txt"; then
    result PASS reproducible "every item's results equal, per-key p50 and p95 within 25 %"
  else
    result FAIL reproducible "$(head -1 "$out/chinese/compare.txt")"
  fi
  python3 -I $here/score.py --table "$s1" "$s2" > "$out/chinese/table.md" &&
    result PASS table "$out/chinese/table.md" || result FAIL table
  bar1=0 bar2=0
  python3 -I $here/score.py --bar "$s1" > "$out/chinese/bar.txt" || bar1=$?
  python3 -I $here/score.py --bar "$s2" > "$out/chinese/bar2.txt" || bar2=$?
  if ((bar1 == 0 && bar2 == 0)); then
    result PASS bar "$out/chinese/bar.txt (run2: $out/chinese/bar2.txt)"
  else
    m1=$(grep -c ^FAIL "$out/chinese/bar.txt" || true)
    m2=$(grep -c ^FAIL "$out/chinese/bar2.txt" || true)
    result FAIL bar "run1: $m1 miss ($out/chinese/bar.txt), run2: $m2 miss ($out/chinese/bar2.txt)"
  fi
else
  result FAIL reproducible "a run has no summary"
fi

! grep -q '^FAIL' "$results"
