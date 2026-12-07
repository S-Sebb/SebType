#!/usr/bin/env bash
# Builds and runs core-test, japanese-test, and japanese-model-test (with engines/sebtype-lm/japanese.gguf)
# on yanglab16 in the pinned Fedora container. llama.cpp is fetched at its pinned commit into the cache.
#
#   core/test/japanese.sh [GTEST_FILTER]
#
# Prints the test's log path last (~/scratch/SebType/<issue>/core-japanese.log); exit 0 only if all pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
source tools/lib.sh

if [[ ! ${CORE_IN_LOCK:-} ]]; then
  log=$TASK_OUT/core-japanese.log
  mkdir -p "$TASK_OUT"
  fedora_container
  extra="cmake ninja-build gtest-devel"
  if [[ ${#container[@]} -gt 0 ]]; then
    base=${container[-1]}
    image=localhost/sebtype-fedora-core:$(sha256sum <<<"$base $extra" | head -c 12)
    podman image exists "$image" ||
      podman build -q -t "$image" -f - "$CACHE" <<<"FROM $base
RUN dnf -y --setopt=throttle=35M install $extra && dnf clean all" >/dev/null
    container=("${container[@]:0:${#container[@]}-1}" -w "$(pwd -P)" "$image")
  fi
  llama=$(engines/sebtype-lm/fetch-llama.sh)
  build_lock 30 core-japanese "${container[@]}" env CORE_IN_LOCK=1 LLAMA_DIR="$llama" core/test/japanese.sh "$@" \
    > "$log" 2>&1 || { status=$?; tail -40 "$log" >&2; }
  echo "$log"
  exit "${status:-0}"
fi

build=$TASK_OUT/core-japanese-build-$(pwd -P | sha256sum | head -c 8)
cmake -S core -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DSEBTYPE_MOZC=OFF -DSEBTYPE_JAPANESE=ON -DSEBTYPE_JAPANESE_MODEL=ON \
  -DLLAMA_DIR="$LLAMA_DIR"
ninja -C "$build" -j "$BUILD_JOBS" core-test japanese-test japanese-model-test
"$build/core-test" ${1:+--gtest_filter="$1"}
"$build/japanese-test" ${1:+--gtest_filter="$1"}
"$build/japanese-model-test" ${1:+--gtest_filter="$1"}
