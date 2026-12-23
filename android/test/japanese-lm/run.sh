#!/usr/bin/env bash
# The Japanese harness (#565): runs SebType's native Japanese stacks (default: ja-pc and ja-touch, or any
# stacks passed via SEBTYPE_JA_STACKS) on every held-out set in sets/, twice (run1 and run2), verifies
# strict 0-diff reproducibility and latency stability (score.py --compare), generates the comparison
# table (score.py --table), and runs the quality bar check when a baseline stack (ref / saved Mozc summary) is present.
#
#   [ISSUE=565] [SEBTYPE_JA_STACKS="ja-pc ja-touch"] android/test/japanese-lm/run.sh
#
# Writes one line per check to ~/scratch/SebType/<issue>/test-japanese-lm-results.txt, the Markdown
# table to japanese/table.md next to it, and logs/outputs to japanese/run1/ and japanese/run2/.
# Exit 0 only if all checks pass. Runs only on yanglab16 (bench.sh).
set -uo pipefail
cd "$(dirname "$0")/../../.."
source tools/lib.sh

here=android/test/japanese-lm
out=$TASK_OUT
results=$out/test-japanese-lm-results.txt
mkdir -p "$out/japanese"
: > "$results"
result() { echo "$1 $2${3:+: $3}" | tee -a "$results"; }

required_sets=(
  sent-chat sent-news long-chat long-news
  predict-chat predict-news next-chat next-news
  katakana-loanword proper-nouns hiragana-stay
  romaji-variants typo mozc-words
)
for s in "${required_sets[@]}"; do
  [[ -s $here/sets/$s.tsv ]] || { echo "preflight: $here/sets/$s.tsv missing (make_sets.py makes it)"; exit 1; }
done

read -ra stacks <<< "${SEBTYPE_JA_STACKS:-ja-pc ja-touch}"

bench() {
  timeout 18000 "$here/bench.sh" "$1" "${stacks[@]}"
}

for run in run1 run2; do
  if bench "$run" > "$out/japanese/$run.log" 2>&1 && [[ -s $out/japanese/$run/summary.json ]]; then
    result PASS "$run" "$out/japanese/$run/summary.json"
  else
    result FAIL "$run" "see $out/japanese/$run.log"
  fi
done

s1=$out/japanese/run1/summary.json
s2=$out/japanese/run2/summary.json
score_bin=${CARGO_TARGET_DIR:-target}/release/sebtype-score
if [[ ! -x $score_bin ]]; then
  PATH="$HOME/.cargo/bin:${SEBTYPE_ANDROID_RUST:+$SEBTYPE_ANDROID_RUST/bin:}$PATH" \
    cargo build --release --locked -q -p sebtype-bench --bin sebtype-score
fi
if [[ -s $s1 && -s $s2 ]]; then
  if "$score_bin" ja-score --compare "$s1" "$s2" > "$out/japanese/compare.txt"; then
    result PASS reproducible "$(head -1 "$out/japanese/compare.txt")"
  else
    result FAIL reproducible "$(head -1 "$out/japanese/compare.txt")"
  fi
  if "$score_bin" ja-score --table "$s1" "$s2" > "$out/japanese/table.md"; then
    result PASS table "$out/japanese/table.md"
  else
    result FAIL table "see $out/japanese/table.md"
  fi
  # Gate each SebType Japanese candidate stack against its matching Mozc baseline (0.0-pt slack),
  # falling back to the archived Mozc summary (baselines/mozc.json) when mozc-* isn't in this run.
  mozc_baseline=$here/baselines/mozc.json
  bar_base_args=()
  [[ -s $mozc_baseline ]] && bar_base_args=(--baseline "$mozc_baseline")
  check_bar() {
    local label=$1 cand=$2 base=$3
    local b1=0 b2=0
    "$score_bin" ja-score --bar "${bar_base_args[@]}" "$s1" "$cand" "$base" > "$out/japanese/bar-$label.txt" || b1=$?
    "$score_bin" ja-score --bar "${bar_base_args[@]}" "$s2" "$cand" "$base" > "$out/japanese/bar-$label-run2.txt" || b2=$?
    if ((b1 == 0 && b2 == 0)); then
      result PASS "bar-$label" "$out/japanese/bar-$label.txt (run2: $out/japanese/bar-$label-run2.txt)"
    else
      m1=$(grep -c ^FAIL "$out/japanese/bar-$label.txt" || true)
      m2=$(grep -c ^FAIL "$out/japanese/bar-$label-run2.txt" || true)
      result FAIL "bar-$label" "run1: $m1 miss ($out/japanese/bar-$label.txt), run2: $m2 miss ($out/japanese/bar-$label-run2.txt)"
    fi
  }
  if [[ " ${stacks[*]} " == *" ja-pc "* ]] && { [[ " ${stacks[*]} " == *" mozc-pc "* ]] || [[ -s $mozc_baseline ]]; }; then
    check_bar pc ja-pc mozc-pc
  fi
  if [[ " ${stacks[*]} " == *" ja-touch "* ]] && { [[ " ${stacks[*]} " == *" mozc-touch "* ]] || [[ -s $mozc_baseline ]]; }; then
    check_bar touch ja-touch mozc-touch
  fi
  if [[ " ${stacks[*]} " == *" ja-core "* ]] && { [[ " ${stacks[*]} " == *" ref "* || " ${stacks[*]} " == *" mozc-pc "* || " ${stacks[*]} " == *" mozc-touch "* ]] || [[ -s $mozc_baseline ]]; }; then
    bar1=0 bar2=0
    "$score_bin" ja-score --bar "${bar_base_args[@]}" "$s1" > "$out/japanese/bar.txt" || bar1=$?
    "$score_bin" ja-score --bar "${bar_base_args[@]}" "$s2" > "$out/japanese/bar2.txt" || bar2=$?
    if ((bar1 == 0 && bar2 == 0)); then
      result PASS bar "$out/japanese/bar.txt (run2: $out/japanese/bar2.txt)"
    else
      m1=$(grep -c ^FAIL "$out/japanese/bar.txt" || true)
      m2=$(grep -c ^FAIL "$out/japanese/bar2.txt" || true)
      result FAIL bar "run1: $m1 miss ($out/japanese/bar.txt), run2: $m2 miss ($out/japanese/bar2.txt)"
    fi
  fi
else
  result FAIL reproducible "a run has no summary"
fi

! grep -q '^FAIL' "$results"
