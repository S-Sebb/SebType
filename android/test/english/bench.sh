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
  build_lock 90 english-harness env ENGLISH_IN_LOCK=1 $here/bench.sh "$@" >&2
  ls "$out"/*.tsv "$out"/*.log
  echo "$out/summary.json"
  exit
fi

mkdir -p "$out"
rm -f "$out"/*.tsv
build=$here/build
# SebType's own model: the committed one (engines/sebtype-lm/english.gguf), or SEBTYPE_MODEL, a GGUF file on
# this machine (tools/english-lm). llama.cpp (MIT) is fetched at a pinned commit.
model=${SEBTYPE_MODEL:-engines/sebtype-lm/english.gguf}
llama=$(engines/sebtype-lm/fetch-llama.sh)
cmake -S $here -B $build -G Ninja -DCMAKE_BUILD_TYPE=Release -DLLAMA_DIR="$llama" \
  > "$out/build.log"
ninja -C $build -j "$BUILD_JOBS" english-core >> "$out/build.log"

# core is SebType's English engine (core/src/english.cpp + native C++20 decoder on data/en-dict/en_US.dict),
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
    jobs+=("$build/$exe $set $out/$name.$(basename "$set") $files")
  done
done
printf '%s\n' "${jobs[@]}" | xargs -P "$BUILD_JOBS" -I{} sh -c '{} 2>>"$0/run.log"' "$out"
python3 -I $here/score.py "$out" > "$out/summary.json"
