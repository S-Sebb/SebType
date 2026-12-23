#!/usr/bin/env bash
# The Chinese harness (#259, #564, 4-tier overhaul): runs PinyinEngine alone (data/chinese/zh.dict) and
# the keyboard's own code (crates/sebtype-pinyin/src/chinese.rs around PinyinEngine, #264) alongside the reference model
# on every set in sets/manifest.tsv, twice, checks that the two runs agree and that the keyboard's 中文
# passes the quality bar (score.py --bar, #557).
#
#   [SEBTYPE_ZH_MODEL=PATH] [SEBTYPE_ZH_REF=REV] [CHINESE_MODEL_STACK=1] \
#     [SEBTYPE_ZH_OPTIONS="rerank=4 rankWeight=1.5"] \
#     [SEBTYPE_ZH_GEN_OPTIONS="generate=2 generatedRank=2"] android/test/chinese-lm/run.sh
#
# PATH is an .sblm file, by default the shipped engines/sebtype-lm/chinese.sblm. The reference is
# engines/sebtype-lm/chinese.sblm at REV, by default origin/main (or SEBTYPE_ZH_BASELINE=SUMMARY.json when
# REV does not yet ship chinese.sblm). The standalone `model` stack is opt-in
# (CHINESE_MODEL_STACK=1) since score.py --bar checks `core` vs `ref`.
# One line per check in ~/scratch/SebType/<issue>/test-chinese-lm-results.txt, the table in
# chinese/table.md next to it, logs in chinese/run1/ and run2/.
# Exit 0 only if all pass. It runs only on yanglab16 (bench.sh).
set -uo pipefail
cd "$(dirname "$0")/../../.."
source tools/lib.sh

here=android/test/chinese-lm
out=$TASK_OUT
results=$out/test-chinese-lm-results.txt
mkdir -p "$out/chinese"; : > "$results"
result() { echo "$1 $2${3:+: $3}" | tee -a "$results"; }

manifest=$here/sets/manifest.tsv
[[ -s $manifest ]] || { echo "preflight: $manifest missing"; exit 1; }
while IFS=$'\t' read -r name file _; do
  [[ -z $name || $name == name || $name == \#* ]] && continue
  [[ -s $here/sets/$file ]] || { echo "preflight: $here/sets/$file missing"; exit 1; }
done < "$manifest"

model=${SEBTYPE_ZH_MODEL:-engines/sebtype-lm/chinese.sblm}
ref_rev=${SEBTYPE_ZH_REF:-origin/main}
ref=
ref_beam=
bar_base_args=()
if [[ -n ${SEBTYPE_ZH_BASELINE:-} ]]; then
  [[ -s $SEBTYPE_ZH_BASELINE ]] || { echo "preflight: SEBTYPE_ZH_BASELINE missing: $SEBTYPE_ZH_BASELINE"; exit 1; }
  bar_base_args=(--baseline "$SEBTYPE_ZH_BASELINE")
elif git cat-file -e "$ref_rev:engines/sebtype-lm/chinese.sblm" 2>/dev/null; then
  ref=$out/chinese/reference.sblm
  git show "$ref_rev:engines/sebtype-lm/chinese.sblm" > "$ref" ||
    { echo "preflight: could not extract reference model at $ref_rev"; exit 1; }
  if git cat-file -e "$ref_rev:crates/sebtype-pinyin/src/chinese/types.rs" 2>/dev/null; then
    ref_beam=$(git show "$ref_rev:crates/sebtype-pinyin/src/chinese/types.rs" | sed -n 's/.*const BEAM: i32 = \([0-9][0-9]*\);.*/\1/p' | head -1)
  elif git cat-file -e "$ref_rev:crates/sebtype-pinyin/src/chinese.rs" 2>/dev/null; then
    ref_beam=$(git show "$ref_rev:crates/sebtype-pinyin/src/chinese.rs" | sed -n 's/.*const BEAM: i32 = \([0-9][0-9]*\);.*/\1/p' | head -1)
  else
    ref_beam=$(git show "$ref_rev:core/src/chinese.cpp" | sed -n 's/.*kBeam = \([0-9][0-9]*\).*/\1/p' | head -1)
  fi
  [[ $ref_beam ]] || { echo "preflight: could not read BEAM/kBeam at $ref_rev"; exit 1; }
else
  echo "preflight: no engines/sebtype-lm/chinese.sblm at $ref_rev (set SEBTYPE_ZH_BASELINE=SUMMARY.json)"
  exit 1
fi
read -ra options <<< "${SEBTYPE_ZH_OPTIONS:-}"
read -ra gen <<< "${SEBTYPE_ZH_GEN_OPTIONS:-}"
((${#gen[@]})) && options+=(-- "${gen[@]}")
model_stack=${CHINESE_MODEL_STACK:-0}
bench() { # timeout: the build lock's wait (3 h for its 120 minutes) and the run
  CHINESE_CORE=1 CHINESE_MODEL_STACK=$model_stack CHINESE_REF=$ref CHINESE_REF_BEAM=$ref_beam \
    timeout 18000 $here/bench.sh "$1" $model "${options[@]}"
}
for run in run1 run2; do
  if bench $run > "$out/chinese/$run.log" 2>&1 && [[ -s $out/chinese/$run/summary.json ]]; then
    result PASS "$run" "$out/chinese/$run/summary.json"
  else
    result FAIL "$run" "see $out/chinese/$run.log"
  fi
done

s1=$out/chinese/run1/summary.json s2=$out/chinese/run2/summary.json
score_bin=${CARGO_TARGET_DIR:-target}/release/sebtype-score
if [[ ! -x $score_bin ]]; then
  PATH="$HOME/.cargo/bin:${SEBTYPE_ANDROID_RUST:+$SEBTYPE_ANDROID_RUST/bin:}$PATH" \
    cargo build --release --locked -q -p sebtype-bench --bin sebtype-score
fi
if [[ -s $s1 && -s $s2 ]]; then
  if "$score_bin" zh-score --compare "$s1" "$s2" > "$out/chinese/compare.txt"; then
    result PASS reproducible "every item's results equal, per-key p50 and p95 within 25 %"
  else
    result FAIL reproducible "$(head -1 "$out/chinese/compare.txt")"
  fi
  "$score_bin" zh-score --table "$s1" "$s2" > "$out/chinese/table.md" &&
    result PASS table "$out/chinese/table.md" || result FAIL table
  bar1=0 bar2=0
  "$score_bin" zh-score --bar "${bar_base_args[@]}" "$s1" > "$out/chinese/bar.txt" || bar1=$?
  "$score_bin" zh-score --bar "${bar_base_args[@]}" "$s2" > "$out/chinese/bar2.txt" || bar2=$?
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
