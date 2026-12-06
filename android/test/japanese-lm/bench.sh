#!/usr/bin/env bash
# Builds the Japanese harness (#565) and runs SebType's Mozc baseline (mozc-pc and mozc-touch) on every
# set, on yanglab16 alone, in the pinned Fedora container (tools/lib.sh, fedora_container) in the build
# lock and under its caps.
#
#   android/test/japanese-lm/bench.sh RUN_NAME [STACK...]
#   android/test/japanese-lm/bench.sh --dev DEV_DIR OUT_DIR [STACK...]
#
# Default STACK list: mozc-pc mozc-touch. Each job gets a fresh temporary Mozc profile, TZ=UTC, and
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
  fedora_container -v "$BAZEL_CACHE:$BAZEL_CACHE"
  ((${#container[@]})) ||
    { echo "preflight: the Japanese harness runs only on yanglab16, in its pinned Fedora container" >&2; exit 1; }
  dockerfile="FROM ${container[-1]}
RUN dnf -y --setopt=throttle=35M install cmake ninja-build protobuf-devel && dnf clean all"
  image=localhost/sebtype-fedora-ja:$(sha256sum <<<"$dockerfile" | head -c 12)
  if ! podman image exists "$image"; then
    podman build -q -t "$image" -f - "$CACHE" <<<"$dockerfile" >/dev/null
  fi
  container=("${container[@]:0:${#container[@]}-1}" -w "$(pwd -P)" "$image")

  # Ensure Android NDK path exists for mozc_bazel if we need to build libsebtype-mozc.so.
  ndk_home=${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/28.2.13676358}
  mozc_hash=$(sebtype_mozc_hash)
  mozc_cache=$CACHE/japanese-lm/mozc-$mozc_hash
  if [[ -z ${SEBTYPE_MOZC_LIB:-} && ! ( -f $mozc_cache/.ready && -s $mozc_cache/libsebtype-mozc.so ) && ! -d $ndk_home ]]; then
    tools/android-tools.sh >&2
  fi

  lock_mins=5
  if [[ -z ${SEBTYPE_MOZC_LIB:-} && ! ( -f $mozc_cache/.ready && -s $mozc_cache/libsebtype-mozc.so ) ]]; then
    lock_mins=30
  fi
  build_lock "$lock_mins" japanese-harness "${container[@]}" \
    env JAPANESE_IN_CONTAINER=1 ISSUE="${ISSUE:-}" BAZEL_CACHE="$BAZEL_CACHE" \
    ANDROID_NDK_HOME="$ndk_home" SEBTYPE_MOZC_LIB="${SEBTYPE_MOZC_LIB:-}" \
    JAPANESE_JOBS="${JAPANESE_JOBS:-16}" \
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
((${#stacks[@]})) || stacks=(mozc-pc mozc-touch)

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

cache_mozc_lib() {
  local src_so=$1 dest_dir=$2 hash=$3 tmp
  mkdir -p "$(dirname "$dest_dir")"
  tmp=$(mktemp -d "$(dirname "$dest_dir")/.tmp.$hash.XXXXXX")
  install -pm 755 "$src_so" "$tmp/libsebtype-mozc.so"
  touch "$tmp/.ready"
  mv -T "$tmp" "$dest_dir" 2>/dev/null || rm -rf "$tmp"
}

# Locate or build libsebtype-mozc.so, reusing cached Mozc builds from $CACHE / $BAZEL_CACHE.
mozc_lib=${SEBTYPE_MOZC_LIB:-}
if [[ -z $mozc_lib ]]; then
  mozc_hash=$(sebtype_mozc_hash)
  mozc_cache=$CACHE/japanese-lm/mozc-$mozc_hash
  rpm_cache=$BAZEL_CACHE/mozc/work/components/mozc/$mozc_hash
  if [[ -f $mozc_cache/.ready && -s $mozc_cache/libsebtype-mozc.so ]]; then
    mozc_lib=$mozc_cache/libsebtype-mozc.so
  elif [[ -f $rpm_cache/.ready && -s $rpm_cache/libsebtype-mozc.so ]]; then
    cache_mozc_lib "$rpm_cache/libsebtype-mozc.so" "$mozc_cache" "$mozc_hash"
    mozc_lib=$mozc_cache/libsebtype-mozc.so
  else
    source tools/mozc-bazel.sh
    echo "bench.sh: building libsebtype-mozc.so (hash=$mozc_hash)..." >> "$out/build.log"
    mozc_bazel oss_linux build //sebtype:libsebtype-mozc.so >> "$out/build.log" 2>&1
    built_so=$(mozc_files oss_linux //sebtype:libsebtype-mozc.so | head -1)
    cache_mozc_lib "$built_so" "$mozc_cache" "$mozc_hash"
    mozc_lib=$mozc_cache/libsebtype-mozc.so
  fi
fi
[[ -s $mozc_lib ]] || { echo "bench.sh: libsebtype-mozc.so missing at $mozc_lib" >&2; exit 1; }

build=$TASK_OUT/japanese/build-$(pwd -P | sha256sum | head -c 8)
cmake -S "$here" -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DSEBTYPE_MOZC_LIB="$mozc_lib" >> "$out/build.log" 2>&1
ninja -C "$build" -j "$BUILD_JOBS" jabench fixed_clock >> "$out/build.log" 2>&1

work=$(mktemp -d "$SCRATCH/cache/japanese-bench.XXXXXX")
trap 'rm -rf "$work"' EXIT

export TZ=UTC

run_job() {
  local stack=$1 set_path=$2 name=$3 out_dir=$4 build_dir=$5 work_dir=$6
  local prof="$work_dir/profile-$stack-$name"
  mkdir -p "$prof"
  local opts=()
  local kind=${name#dev-}
  case $stack in
    mozc-pc)
      if [[ $kind == predict-* ]]; then
        opts=(mode=pc convert=0)
      else
        opts=(mode=pc convert=1)
      fi
      ;;
    mozc-touch)
      opts=(mode=touch convert=0)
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
    # PC Mozc has no zero-query next-word predictor; skip next-* rather than recording empty timings.
    [[ $stack == mozc-pc && $kind == next-* ]] && continue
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
