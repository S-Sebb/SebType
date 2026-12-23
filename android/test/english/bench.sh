#!/usr/bin/env bash
# Builds the English harness and runs SebType's English engine on every test set.
#
#   android/test/english/bench.sh RUN_NAME
#
# Writes the raw results and score.py's summary to ~/scratch/SebType/<issue>/english/RUN_NAME/ and prints
# the summary's path last.
set -euo pipefail
cd "$(dirname "$0")/../../.."
source tools/lib.sh

run=$1
here=android/test/english
out=$TASK_OUT/english/$run
# The whole run holds this machine's build lock, under its CPU and memory caps. Only the results' paths
# go to stdout: the lock's own messages go to stderr.
if [[ ! ${ENGLISH_IN_LOCK:-} ]]; then
  fedora_container -w "$(pwd -P)"
  # shellcheck disable=SC2154  # container: set by fedora_container
  build_lock 90 english-harness "${container[@]}" env ENGLISH_IN_LOCK=1 \
    ISSUE="${ISSUE:-}" SEBTYPE_MODEL="${SEBTYPE_MODEL:-}" $here/bench.sh "$@" >&2
  ls "$out"/*.tsv "$out"/*.log
  echo "$out/summary.json"
  exit
fi

mkdir -p "$out"
rm -f "$out"/*.tsv
build=${CARGO_TARGET_DIR:-target}/release
# SebType's own model: the committed one (engines/sebtype-lm/english.sblm), or SEBTYPE_MODEL, an .sblm file on
# this machine (tools/english-lm).
model=${SEBTYPE_MODEL:-engines/sebtype-lm/english.sblm}
CARGO_BUILD_JOBS="$BUILD_JOBS" cargo build --release --locked -p sebtype-bench --bin english-core --bin sebtype-score > "$out/build.log" 2>&1

# core is SebType's pure-Rust English engine (crates/sebtype-english + sebtype-lm on data/en-dict/en_US.dict),
# gated by score.py --bar against today.json.
stacks=(
  "core english-core $here/layout.tsv data/en-dict/en_US.dict $model"
)
# One process per set; each runs on one thread (the model's own setting), BUILD_JOBS at a time.
jobs=()
for s in "${stacks[@]}"; do
  read -r name exe files <<< "$s"
  for set in $here/sets/*.tsv; do
    [[ $set == */wikinews-articles.tsv ]] && continue
    extra=""
    [[ $(basename "$set") == ctx-multiturn.tsv ]] && extra=" session=1"
    jobs+=("$build/$exe $set $out/$name.$(basename "$set") $files$extra")
  done
done
printf '%s\n' "${jobs[@]}" | xargs -P "$BUILD_JOBS" -I{} sh -c '{} 2>>"$0/run.log"' "$out"
"$build/sebtype-score" en-score "$out" > "$out/summary.json"
