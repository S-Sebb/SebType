#!/usr/bin/env bash
# Runs the Japanese LM data preparation steps in order:
#   1. Dev sets (android/test/japanese-lm/make_sets.py --dev -> RUN_DIR/dev)
#   2. Corpus & train-split counts (corpus.py -> overlap.py hard zero-overlap gate)
#   3. Tokenizer (tokenizer.py -> RUN_DIR/data/tokenizer.model)
#   4. Packed binary token & word-boundary streams (pack.py -> dev.0 + train.SEEDS)
#
#   tools/japanese-lm/prepare.sh RUN_DIR [TRAIN_SEEDS...]   (default seeds: 0 1 2 3; ~8.7B tokens)
set -euo pipefail
run=$1; shift
seeds=${*:-0 1 2 3}
py=("$HOME/scratch/SebType/cache/japanese-lm-venv/bin/python" -I -W ignore)
cd "$(dirname "$0")"
d=$run/data harness=../../android/test/japanese-lm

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

step "$run/dev/dev-typo.tsv" "$harness/make_sets.py" "$d/src" -- \
  "${py[@]}" "$harness/make_sets.py" "$d/src" "$run/dev" --dev

corpus() {
  "${py[@]}" corpus.py "$run" --counts-out "$run/corpus-counts.tsv" && "${py[@]}" overlap.py "$run"
}
step "$d/corpus/wikipedia.txt" corpus.py overlap.py common.py "$harness/sets" "$run/dev" "$d/src" -- corpus

step "$d/tokenizer.model" tokenizer.py "$d/corpus/wikipedia.txt.stamp" -- \
  "${py[@]}" tokenizer.py "$run"

packed=(pack.py common.py "$d/tokenizer.model.stamp" "$d/corpus/wikipedia.txt.stamp")
pack_step() {
  local base=$1 split=$2 seed=$3
  local bin=$base.bin wb=$base.wb
  # Verify both paired files exist and match uint16 (.bin) vs uint8 (.wb) lengths before reusing stamp.
  if [[ -s $bin && -s $wb ]]; then
    local bsz wsz
    bsz=$(stat -c %s "$bin")
    wsz=$(stat -c %s "$wb")
    if ((bsz != 2 * wsz)); then
      rm -f "$bin.stamp"
    fi
  else
    rm -f "$bin.stamp"
  fi
  step "$bin" "${packed[@]}" -- "${py[@]}" pack.py "$run" "$split" "$seed"
}
pack_step "$d/dev.0" dev 0
for s in $seeds; do
  pack_step "$d/train.$s" train "$s"
done
