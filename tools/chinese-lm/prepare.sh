#!/usr/bin/env bash
# The data steps after fetch.sh, in order: pypinyin's corrected readings (common.py readings), the dev sets
# (android/test/chinese-lm/make_sets.py --dev and sebtype-score zh-make-slips --dev, in RUN_DIR/dev), the corpus,
# which leaves them and the test sets out (overlap.py checks it), the tokenizer and the packed tokens.
#
#   tools/chinese-lm/prepare.sh RUN_DIR [TRAIN_SEEDS...]     (default seeds: 0-5, what config.json trains on)
#
# A step's output is kept only while its inputs are the same (#557): each output has a .stamp next to it, the
# hash of the code and data it was made from, and of the earlier outputs it read.
set -euo pipefail
run=$1; shift
seeds=${*:-0 1 2 3 4 5}
py=("$HOME/scratch/SebType/cache/chinese-lm-venv/bin/python" -I -W ignore)
cd "$(dirname "$0")"
d=$run/data harness=../../android/test/chinese-lm

# step OUT INPUT... -- COMMAND...: runs COMMAND unless OUT is there with the stamp of these INPUTs. The stamp
# goes first: a step stopped halfway leaves its output without one, so it runs again.
step() {
  local out=$1 inputs=() hash; shift
  while [[ $1 != -- ]]; do inputs+=("$1"); shift; done; shift
  for f in "${inputs[@]}"; do
    [[ -e $f ]] || { echo "prepare.sh: missing input $f" >&2; return 1; }
  done
  hash=$(for f in "${inputs[@]}"; do
    if [[ -d $f ]]; then
      if [[ $f == "$d/src" ]]; then
        find -L "$f" -type f -printf '%P %s %T@\n' | LC_ALL=C sort
      else
        find -L "$f" -type f | LC_ALL=C sort | while IFS= read -r p; do
          printf '%s\n' "${p#"$f"/}"
          sha256sum "$p"
        done
      fi
    else
      cat "$f"
    fi
  done | sha256sum | cut -c1-16)
  [[ -s $out && $(cat "$out.stamp" 2>/dev/null) == "$hash" ]] && return
  rm -f "$out.stamp"
  "$@"
  echo "$hash" > "$out.stamp"
}

step "$d/readings.tsv" common.py "$d/src/rime-frost-schemas.zip" -- \
  "${py[@]}" common.py readings "$d/src/rime-frost-schemas.zip" "$d/readings.tsv"
step "$run/dev/dev-typo.tsv" $harness/make_sets.py common.py "$d/readings.tsv.stamp" "$d/src" -- \
  "${py[@]}" $harness/make_sets.py "$d/src" "$d/readings.tsv" "$run/dev" --dev
corpus() { "${py[@]}" corpus.py "$run" && "${py[@]}" overlap.py "$run"; }
# Keep the dev slips and committed curated dev sets in the overlap filter before building the corpus.
make_dev_slips() {
  local repo target_dir build
  repo=$(realpath ../..)
  if [[ -n ${CARGO_TARGET_DIR:-} ]]; then
    if [[ $CARGO_TARGET_DIR == /* ]]; then
      target_dir=$CARGO_TARGET_DIR
    else
      target_dir=$repo/$CARGO_TARGET_DIR
    fi
  else
    target_dir=$repo/target
  fi
  build=$target_dir/release
  (
    cd "$repo"
    source tools/lib.sh
    CARGO_TARGET_DIR="$target_dir" \
      PATH="$HOME/.cargo/bin:${SEBTYPE_ANDROID_RUST:+$SEBTYPE_ANDROID_RUST/bin:}$PATH" \
      cargo build --release --locked -q -p sebtype-bench --bin sebtype-score
  )
  "$build/sebtype-score" zh-make-slips --dev "$run/dev"
}
step "$run/dev/dev-slips-pc.tsv" ../../crates/sebtype-bench/src/zh_tools.rs ../../crates/sebtype-bench/src/py_compat.rs -- \
  make_dev_slips
copy_curated_dev() {
  mkdir -p "$run/dev"
  cp "$harness"/dev/dev-*.tsv "$run/dev/"
}
step "$run/dev/dev-chat-daily.tsv" "$harness/dev" -- copy_curated_dev
step "$d/corpus/wikipedia.txt" corpus.py overlap.py common.py $harness/sets $harness/dev "$run/dev" "$d/src" -- corpus
step "$d/tokenizer.model" tokenizer.py "$d/corpus/wikipedia.txt.stamp" -- "${py[@]}" tokenizer.py "$run"
packed=(pack.py common.py "$d/tokenizer.model.stamp" "$d/corpus/wikipedia.txt.stamp")
step "$d/dev.0.bin" "${packed[@]}" -- "${py[@]}" pack.py "$run" dev 0
for s in $seeds; do step "$d/train.$s.bin" "${packed[@]}" -- "${py[@]}" pack.py "$run" train "$s"; done
