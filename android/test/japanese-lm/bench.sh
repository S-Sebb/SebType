#!/usr/bin/env bash
# Builds the Japanese harness (#565) and runs SebType's native Japanese stacks (ja-pc, ja-touch,
# ja-dict, ja-dict-touch, ja-core) on every set, on yanglab16 alone, in the pinned Fedora container
# (tools/lib.sh, fedora_container) in the build lock and under its caps.
#
#   android/test/japanese-lm/bench.sh RUN_NAME [STACK...]
#   android/test/japanese-lm/bench.sh --dev DEV_DIR OUT_DIR [STACK...]
#
# Default STACK list: ja-pc ja-touch. Each job gets a fresh temporary user profile, TZ=UTC, and
# LD_PRELOAD=libfixed_clock.so (freezing wall-clock time to 2025-01-01T00:00:00Z while leaving
# CLOCK_MONOTONIC untouched for real latency timing) for strict 0-diff reproducibility across runs.
#
# Writes each stack's results per set and score.py's summary to ~/scratch/SebType/<issue>/japanese/RUN_NAME/
# and prints the result paths, summary.json last.
set -euo pipefail
cd "$(dirname "$0")/../../.."
source tools/lib.sh
here=android/test/japanese-lm

if (($# == 0)); then
  echo "usage: bench.sh RUN_NAME [STACK...] | bench.sh --dev DEV_DIR OUT_DIR [STACK...]" >&2
  exit 2
fi

if [[ ! ${JAPANESE_IN_CONTAINER:-} ]]; then
  fedora_container
  ((${#container[@]})) ||
    { echo "preflight: the Japanese harness runs only on yanglab16, in its pinned Fedora container" >&2; exit 1; }
  dockerfile="FROM ${container[-1]}
RUN dnf -y --setopt=throttle=35M install cmake ninja-build && dnf clean all"
  image=localhost/sebtype-fedora-ja:$(sha256sum <<<"$dockerfile" | head -c 12)
  if ! podman image exists "$image"; then
    podman build -q -t "$image" -f - "$CACHE" <<<"$dockerfile" >/dev/null
  fi
  container=("${container[@]:0:${#container[@]}-1}" -w "$(pwd -P)" "$image")

  want_lm=0
  if [[ ${1:-} == --dev ]]; then
    outer_stacks=("${@:4}")
  else
    outer_stacks=("${@:2}")
  fi
  if ((${#outer_stacks[@]} == 0)); then
    want_lm=1
  else
    for s in "${outer_stacks[@]}"; do
      [[ $s == ja-pc || $s == ja-touch || $s == ja-core ]] && want_lm=1
    done
  fi
  llama_dir=${LLAMA_DIR:-}
  if ((want_lm)) && [[ -z $llama_dir ]]; then
    llama_dir=$(engines/sebtype-lm/fetch-llama.sh)
  fi
  default_jobs=16
  if ((want_lm)); then
    default_jobs=1
  fi
  build_lock 10 japanese-harness "${container[@]}" \
    env JAPANESE_IN_CONTAINER=1 ISSUE="${ISSUE:-}" \
    JA_DICT="${JA_DICT:-}" JA_MODEL="${JA_MODEL:-}" JA_MODEL_OPTIONS="${JA_MODEL_OPTIONS:-}" \
    LLAMA_DIR="$llama_dir" JAPANESE_JOBS="${JAPANESE_JOBS:-$default_jobs}" \
    "$here/bench.sh" "$@" >&2
  [[ ${1:-} == --dev ]] && exit
  printf '%s\n' "$TASK_OUT/japanese/$1"/*.tsv "$TASK_OUT/japanese/$1/summary.json"
  exit
fi

dev=
if [[ ${1:-} == --dev ]]; then
  (($# >= 3)) || { echo "usage: bench.sh --dev DEV_DIR OUT_DIR [STACK...]" >&2; exit 2; }
  dev=$2
  out=$3
  shift 3
  [[ $(realpath -m "$dev") != $(realpath -m "$out") ]] ||
    { echo "bench.sh: --dev DEV_DIR and OUT_DIR must be different directories" >&2; exit 2; }
else
  out=$TASK_OUT/japanese/$1
  shift
fi
stacks=("$@")
((${#stacks[@]})) || stacks=(ja-pc ja-touch)

shopt -s nullglob
if [[ $dev ]]; then
  sets=("$dev"/dev-*.tsv)
else
  sets=("$here"/sets/*.tsv)
fi
shopt -u nullglob
((${#sets[@]})) || { echo "bench.sh: no input sets found in ${dev:-$here/sets}" >&2; exit 1; }

mkdir -p "$out"
# Clear stale stack outputs so score.py never picks up leftover TSVs from an earlier run.
# In --dev mode, clear only "$out/$stack.*.tsv" so unrelated files (e.g. dev input sets) are untouched.
if [[ $dev ]]; then
  for stack in "${stacks[@]}"; do
    rm -f "$out/$stack."*.tsv "$out/$stack."*.tsv.keys
  done
else
  rm -f "$out"/*.tsv "$out"/*.tsv.keys
fi
: > "$out/build.log"
: > "$out/run.log"

need_ja_lm=0
for stack in "${stacks[@]}"; do
  case $stack in
    ja-dict|ja-dict-touch) ;;
    ja-pc|ja-touch|ja-core) need_ja_lm=1 ;;
    *)
      echo "bench.sh: unknown stack $stack (supported: ja-pc, ja-touch, ja-dict, ja-dict-touch, ja-core)" >&2
      exit 1
      ;;
  esac
done

ja_dict=${JA_DICT:-data/japanese/ja.dict}
[[ -s $ja_dict ]] || { echo "bench.sh: ja.dict missing at $ja_dict" >&2; exit 1; }

ja_model=${JA_MODEL:-engines/sebtype-lm/japanese.gguf}
cmake_lm_args=(-DSEBTYPE_HARNESS_JA_LM=OFF)
if ((need_ja_lm)); then
  [[ -s $ja_model ]] || { echo "bench.sh: japanese.gguf missing at $ja_model" >&2; exit 1; }
  [[ -d ${LLAMA_DIR:-} ]] || { echo "bench.sh: LLAMA_DIR missing: ${LLAMA_DIR:-}" >&2; exit 1; }
  cmake_lm_args=(-DSEBTYPE_HARNESS_JA_LM=ON -DLLAMA_DIR="$LLAMA_DIR")
fi

build=$TASK_OUT/japanese/build-$(pwd -P | sha256sum | head -c 8)
cmake -S "$here" -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
  "${cmake_lm_args[@]}" >> "$out/build.log" 2>&1
ninja -C "$build" -j "$BUILD_JOBS" jabench fixed_clock >> "$out/build.log" 2>&1

work=$(mktemp -d "$SCRATCH/cache/japanese-bench.XXXXXX")
trap 'rm -rf "$work"' EXIT

export TZ=UTC
export JA_DICT="$ja_dict"
export JA_MODEL="$ja_model"
export JA_MODEL_OPTIONS="${JA_MODEL_OPTIONS:-}"

run_job() {
  local stack=$1 set_path=$2 name=$3 out_dir=$4 build_dir=$5 work_dir=$6
  local prof="$work_dir/profile-$stack-$name"
  mkdir -p "$prof"
  local opts=()
  local kind=${name#dev-}
  case $stack in
    ja-dict)
      if [[ $kind == predict-* ]]; then
        opts=(engine=ja-dict "dict=$JA_DICT" mode=pc convert=0)
      else
        opts=(engine=ja-dict "dict=$JA_DICT" mode=pc convert=1)
      fi
      ;;
    ja-dict-touch)
      opts=(engine=ja-dict "dict=$JA_DICT" mode=touch convert=0)
      ;;
    ja-pc)
      if [[ $kind == predict-* ]]; then
        opts=(engine=ja-core "dict=$JA_DICT" "model=$JA_MODEL" mode=pc convert=0 threads=2)
      else
        opts=(engine=ja-core "dict=$JA_DICT" "model=$JA_MODEL" mode=pc convert=1 threads=2)
      fi
      if [[ -n ${JA_MODEL_OPTIONS:-} ]]; then
        read -ra extra_opts <<< "$JA_MODEL_OPTIONS"
        opts+=("${extra_opts[@]}")
      fi
      ;;
    ja-touch)
      opts=(engine=ja-core "dict=$JA_DICT" "model=$JA_MODEL" mode=touch convert=0 threads=2)
      if [[ -n ${JA_MODEL_OPTIONS:-} ]]; then
        read -ra extra_opts <<< "$JA_MODEL_OPTIONS"
        opts+=("${extra_opts[@]}")
      fi
      ;;
    ja-core)
      if [[ $kind == predict-* || $kind == next-* ]]; then
        opts=(engine=ja-core "dict=$JA_DICT" "model=$JA_MODEL" mode=touch convert=0 threads=2)
      else
        opts=(engine=ja-core "dict=$JA_DICT" "model=$JA_MODEL" mode=pc convert=1 threads=2)
      fi
      if [[ -n ${JA_MODEL_OPTIONS:-} ]]; then
        read -ra extra_opts <<< "$JA_MODEL_OPTIONS"
        opts+=("${extra_opts[@]}")
      fi
      ;;
    *)
      echo "bench.sh: unknown stack $stack" >&2
      return 1
      ;;
  esac
  LD_PRELOAD="$build_dir/libfixed_clock.so" \
    "$build_dir/jabench" "$prof" "$set_path" "$out_dir/$stack.$name.tsv" "${opts[@]}" \
    2>> "$out_dir/run.log"
}
export -f run_job

job_args=()
for set_path in "${sets[@]}"; do
  [[ $set_path == *wikinews-articles.tsv || $set_path == *tatoeba-credits.tsv || $set_path == *wikimedia-credits.tsv ]] && continue
  name=$(basename "$set_path" .tsv)
  kind=${name#dev-}
  for stack in "${stacks[@]}"; do
    # PC stacks have no zero-query next-word predictor; skip next-* rather than recording empty timings.
    [[ ($stack == ja-dict || $stack == ja-pc) && $kind == next-* ]] && continue
    # Replace only the exact output files for the scheduled jobs (never touch unrelated files).
    rm -f "$out/$stack.$name.tsv" "$out/$stack.$name.tsv.keys"
    job_args+=("$stack" "$set_path" "$name")
  done
done

# Run set by set, stacks taking turns under the same load (up to JAPANESE_JOBS parallel workers).
# bash -c receives $0=$out, $1=$build, $2=$work, and xargs appends $3=$stack, $4=$set_path, $5=$name.
printf '%s\0' "${job_args[@]}" | \
  xargs -0 -n 3 -P "${JAPANESE_JOBS:-16}" bash -c 'run_job "$3" "$4" "$5" "$0" "$1" "$2"' \
  "$out" "$build" "$work"

python3 -I "$here/score.py" "$out" ${dev:+"$dev"} > "$out/summary.json"
