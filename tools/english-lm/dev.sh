#!/usr/bin/env bash
# Runs a model on the dev sets (dev_sets.py) through the English harness's SebType stack, on the keyboard's
# own dictionary (data/en-dict/en_US.dict, as core/src/english.cpp), prints the dev numbers and the ranking
# weights tune.py finds for it. With the checkpoint the model was exported from, it also checks the export
# against it (parity.py). On yanglab16, for one model at a time.
#
#   tools/english-lm/dev.sh RUN_DIR MODEL.sblm [CKPT.pt_OR_DIR]
set -euo pipefail
run=$1 model=$2 ckpt=${3:-}
py=$HOME/scratch/SebType/cache/english-lm-venv/bin/python
cd "$(dirname "$0")/../.."
source tools/lib.sh
here=android/test/english

# wait_all PID...: waits for every one, then fails if any did. A bare wait returns 0 whatever the runs did, and
# stopping at the first failure would leave the others writing into the next checkpoint's files (select.sh).
wait_all() {
  local pid failed=0
  for pid in "$@"; do wait "$pid" || failed=1; done
  ((failed == 0)) || { echo "dev.sh: a harness run failed" >&2; return 1; }
}
build=${CARGO_TARGET_DIR:-target}/release
fedora_container -w "$(pwd -P)"
# shellcheck disable=SC2154  # container: set by fedora_container
build_lock 30 english-lm-dev "${container[@]}" env CARGO_BUILD_JOBS="$BUILD_JOBS" \
  cargo build --release --locked -p sebtype-bench --bin english-sebtype --bin sebtype-score > "$run/dev/build.log" 2>&1
out=$run/dev/out
mkdir -p "$out" && rm -f "$out"/* "$run"/dev/*.dump
pids=()
for set in "$run"/dev/*.tsv; do
  name=$(basename "$set" .tsv)
  SEBTYPE_LM_DUMP=$run/dev/$name.dump "$build/english-sebtype" "$set" "$out/sebtype.$name.tsv" \
    $here/layout.tsv data/en-dict/en_US.dict "$model" &
  pids+=($!)
done
wait_all "${pids[@]}"
"$build/sebtype-score" en-score "$out" > "$out/summary.json"
python3 -c "import json,sys; s=json.load(open(sys.argv[1]))['sebtype']; [print(k, {m: v for m, v in s[k].items() if 'ms' not in m}) for k in sorted(s)]; print('NEXT', *(s[k]['top3'] for k in ('next-chat', 'next-news', 'next-texts')))" "$out/summary.json"
[[ -z $ckpt ]] || $py -I tools/english-lm/parity.py "$ckpt" "$run/dev/parity.tsv" "$run/dev/parity.dump"
$py -I tools/english-lm/tune.py "$run/dev"
