#!/usr/bin/env bash
# Builds the Chinese harness and runs today's 中文 (and, given a model, today's 中文 with the model) on every
# set, on yanglab16 alone, in the pinned Fedora container (tools/lib.sh,
# fedora_container) with SebType's librime and its Lua and octagram plugins, which the Linux add-on builds in
# (linux/build-librime.sh's RPMs, #530), in the build lock and under its caps. Elsewhere it would measure the
# system's librime, so it stops.
#
#   [CHINESE_CORE=1] [CHINESE_PINYIN_DICT=PATH] android/test/chinese-lm/bench.sh RUN_NAME [MODEL.gguf [NAME=VALUE...] [-- NAME=VALUE...]]
#                                    NAME=VALUE: zhbench's options; after --, those a third stack ("gen", the
#                                    model with its own candidates) adds to them. CHINESE_CORE=1 adds the
#                                    keyboard's own code ("core", zhbench's core=1), with the model;
#                                    CHINESE_REF=REF.gguf with it, that code with REF too ("ref": run.sh's bar).
#                                    CHINESE_PINYIN_DICT=PATH adds SebType's own PinyinEngine (#564): "pinyin"
#                                    (alone) and, with CHINESE_CORE=1 + MODEL, "pinyin-core" (side-by-side with
#                                    "core"); CHINESE_PINYIN_OPTIONS adds extra zhbench options to pinyin stacks.
#   [CHINESE_CORE=1|only|pinyin-only] [CHINESE_PINYIN_DICT=PATH] android/test/chinese-lm/bench.sh --dev DEV_DIR OUT_DIR [MODEL.gguf [NAME=VALUE...]]
#                                    runs on the dev sets in DEV_DIR (tune.py, tools/chinese-lm/select.sh), with
#                                    score.py's OUT_DIR/summary.json. CHINESE_CORE=only runs core (and pinyin-core
#                                    when CHINESE_PINYIN_DICT is set); CHINESE_CORE=pinyin-only runs pinyin-core
#                                    alone. Pass coreDump=1 to dump core's features for tune.py --core without
#                                    affecting select.sh's dump=1.
#
# Writes each stack's results per set and score.py's summary to ~/scratch/SebType/<issue>/chinese/RUN_NAME/
# and prints the results' paths, the summary's last.
set -euo pipefail
cd "$(dirname "$0")/../../.."
source tools/lib.sh
here=android/test/chinese-lm

if [[ ! ${CHINESE_IN_CONTAINER:-} ]]; then
  fedora_container
  ((${#container[@]})) ||
    { echo "preflight: the Chinese harness runs only on yanglab16, in its container with SebType's librime" >&2; exit 1; }
  # The base build image with SebType's librime, its headers and plugins in place of Fedora's (removed first,
  # so a newer Fedora release can't win), and the harness's build tools.
  source linux/versions.sh
  key=$(librime_built)
  rpms=$(for p in librime librime-lua librime-octagram librime-devel; do basename "$(librime_rpm "$key" $p)"; done)
  # The label puts the key in the tag's hash (the RPMs' names stay the same when librime changes).
  dockerfile="FROM ${container[-1]}
LABEL sebtype.librime=$key
COPY $(echo $rpms) /rpms/
RUN rpm -e --nodeps \$(rpm -qa 'librime*') && dnf -y --setopt=throttle=35M install /rpms/*.rpm opencc-devel cmake ninja-build && rm -r /rpms && dnf clean all"
  image=localhost/sebtype-fedora-zh:$(sha256sum <<<"$dockerfile" | head -c 12)
  if ! podman image exists "$image"; then
    podman build -q -t "$image" -f - "$LIBRIME_CACHE/$key" <<<"$dockerfile" >/dev/null
    # The images of a librime no tree used for two weeks go: build-librime.sh has dropped its RPMs' folder.
    # An image a bench queued in the build lock will run keeps its folder (librime_built marked it).
    podman images --format '{{.Repository}}:{{.Tag}} {{index .Labels "sebtype.librime"}}' localhost/sebtype-fedora-zh |
      while read -r i k; do [[ $k && -d $LIBRIME_CACHE/$k ]] || echo "$i"; done | xargs -r podman rmi >/dev/null 2>&1 || :
  fi
  dict_mount=()
  if [[ ${CHINESE_PINYIN_DICT:-} ]]; then
    dict_real=$(realpath -e "$CHINESE_PINYIN_DICT") || { echo "preflight: CHINESE_PINYIN_DICT not found: $CHINESE_PINYIN_DICT" >&2; exit 1; }
    dict_dir=$(dirname "$dict_real")
    if [[ " ${container[*]} " != *":$dict_dir "* && "$dict_dir" != "$HOME/scratch/SebType" && "$dict_dir" != "$HOME/scratch/SebType/"* && "$dict_dir" != "$SCRATCH" && "$dict_dir" != "$SCRATCH/"* && "$dict_dir" != "$(pwd -P)" && "$dict_dir" != "$(pwd -P)/"* ]]; then
      dict_mount=(-v "$dict_dir:$dict_dir:ro")
    fi
    CHINESE_PINYIN_DICT=$dict_real
  fi
  container=("${container[@]:0:${#container[@]}-1}" "${dict_mount[@]}" -w "$(pwd -P)" "$image")
  # llama.cpp (MIT) is fetched at its pinned commit out here, before the build lock.
  llama=$(engines/sebtype-lm/fetch-llama.sh)
  # Only the results' paths go to stdout: each set's, which score.py --compare reads, and the summary's last.
  build_lock 120 chinese-harness "${container[@]}" env CHINESE_IN_CONTAINER=1 ISSUE="${ISSUE:-}" LLAMA_DIR="$llama" \
    CHINESE_CORE="${CHINESE_CORE:-}" CHINESE_REF="${CHINESE_REF:-}" CHINESE_REF_BEAM="${CHINESE_REF_BEAM:-}" \
    CHINESE_PINYIN_DICT="${CHINESE_PINYIN_DICT:-}" CHINESE_PINYIN_OPTIONS="${CHINESE_PINYIN_OPTIONS:-}" \
    $here/bench.sh "$@" >&2
  [[ $1 == --dev ]] && exit
  printf '%s\n' "$TASK_OUT/chinese/$1"/*.tsv "$TASK_OUT/chinese/$1/summary.json"
  exit
fi

dev=
if [[ $1 == --dev ]]; then dev=$2; out=$3; shift 3; else out=$TASK_OUT/chinese/$1; shift; fi
model=${1:-}; shift || true
options=() gen=()
while (($#)) && [[ $1 != -- ]]; do options+=("$1"); shift; done
(($#)) && { shift; gen=("$@"); }
if [[ ${CHINESE_PINYIN_DICT:-} && ! -s $CHINESE_PINYIN_DICT ]]; then
  echo "preflight: CHINESE_PINYIN_DICT not found: $CHINESE_PINYIN_DICT" >&2
  exit 1
fi
if [[ $dev ]]; then
  if [[ ${CHINESE_CORE:-} == pinyin-only && ( ! $model || ! ${CHINESE_PINYIN_DICT:-} ) ]]; then
    echo "preflight: CHINESE_CORE=pinyin-only requires both a model and CHINESE_PINYIN_DICT" >&2
    exit 1
  elif [[ ${CHINESE_CORE:-} == only && ! $model ]]; then
    echo "preflight: CHINESE_CORE=only requires a model" >&2
    exit 1
  fi
fi
mkdir -p "$out"
rm -f "$out"/*.tsv "$out"/*.keys "$out"/*.dump
work=$(mktemp -d "$SCRATCH/cache/chinese-bench.XXXXXX")
trap 'rm -rf "$work"' EXIT
# The build stays between runs (tune.py runs the dev sets many times), one per checkout: CMake ties a build
# folder to its source folder.
build=$TASK_OUT/chinese/build-$(pwd -P | sha256sum | head -c 8)

# The data the apps ship (data/rime/build.sh), unpacked as the Linux setup does.
zip=$(data/rime/build.sh "$work/assets" | tail -1)
mkdir -p "$work/shared" && unzip -q "$zip" -d "$work/shared"
rpm -q librime librime-lua librime-octagram > "$out/build.log" || : # which librime it runs
cmake -S $here -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DLLAMA_DIR="$LLAMA_DIR" >> "$out/build.log"
ninja -C "$build" -j "$BUILD_JOBS" zhbench zh_lm_test >> "$out/build.log"
[[ $model ]] && "$build/zh_lm_test" "$model" | tee -a "$out/test.log" >&2
[[ ${CHINESE_REF:-} ]] && "$build/zh_lm_test" "$CHINESE_REF" | tee -a "$out/test.log" >&2

# Fixed UTC clock for rime-ice's Lua translators (date_translator, lunar, uuid; #508) and PinyinEngine's
# date/time shortcuts (#564): otherwise wall-clock time changes sj/dt/ts/xq/rq/nl candidates between runs.
export TZ=UTC SEBTYPE_PINYIN_FIXED_TIME=1735689600
mkdir -p "$work/user"
cat > "$work/user/rime.lua" <<'EOF'
local fixed = 1735689600 -- 2025-01-01T00:00:00Z (same epoch as data/rime/build.sh)
local orig_time, orig_date = os.time, os.date
os.time = function(t) return t == nil and fixed or orig_time(t) end
os.date = function(fmt, t) return orig_date(fmt, t == nil and fixed or t) end
os.clock = function() return 0 end
EOF

read -ra pinyin_options <<< "${CHINESE_PINYIN_OPTIONS:-}"

if [[ $dev ]]; then sets=("$dev"/dev-*.tsv); else sets=($here/sets/*.tsv); fi
stacks=(rime)
[[ $model ]] && stacks+=(model)
((${#gen[@]})) && stacks+=(gen)
[[ $model && ${CHINESE_CORE:-} ]] && stacks+=(core)
[[ $model && ${CHINESE_CORE:-} && ${CHINESE_REF:-} ]] && stacks+=(ref)
[[ ${CHINESE_PINYIN_DICT:-} ]] && stacks+=(pinyin)
[[ $model && ${CHINESE_CORE:-} && ${CHINESE_PINYIN_DICT:-} ]] && stacks+=(pinyin-core)
if [[ $dev ]]; then
  if [[ ${CHINESE_CORE:-} == pinyin-only ]]; then
    stacks=(pinyin-core)
  elif [[ ${CHINESE_CORE:-} == only ]]; then
    stacks=(core)
    [[ ${CHINESE_PINYIN_DICT:-} ]] && stacks+=(pinyin-core)
  elif [[ ! $model && ${CHINESE_PINYIN_DICT:-} ]]; then
    stacks=(rime pinyin)
  else
    stacks=(model ${CHINESE_CORE:+core})
    [[ ${CHINESE_PINYIN_DICT:-} ]] && stacks+=(pinyin ${CHINESE_CORE:+pinyin-core})
  fi
fi

# Rime deploys into the user folder on its first start (unzip keeps mtimes only to 2 s, so it rebuilds the
# schema); every Rime job then starts from a copy of that folder, so none of them measures the deploy.
if [[ " ${stacks[*]} " =~ [[:space:]](rime|model|gen|core|ref)[[:space:]] ]]; then
  head -1 $here/sets/sent-chat.tsv > "$work/prime.tsv"
  "$build/zhbench" "$work/shared" "$work/user" "$work/prime.tsv" "$work/prime.out" 2>> "$out/run.log"
fi

jobs=()
# Set by set, the stacks taking turns, so the stacks' latencies are measured under the same load.
for set in "${sets[@]}"; do
  for stack in "${stacks[@]}"; do
    [[ $set == *wikinews-articles.tsv ]] && continue
    name=$(basename "$set" .tsv)
    user_dir="$work/user-$stack-$name"
    args=("$work/shared" "$user_dir" "$set" "$out/$stack.$name.tsv")
    [[ $stack == model ]] && args+=("$model" "${options[@]}")
    [[ $stack == gen ]] && args+=("$model" "${options[@]}" "${gen[@]}")
    [[ $stack == core ]] && args+=("$model" core=1 "${options[@]}")
    [[ $stack == ref ]] && args+=("$CHINESE_REF" core=1 "${options[@]}" ${CHINESE_REF_BEAM:+generate="$CHINESE_REF_BEAM"})
    [[ $stack == pinyin ]] && args+=(engine=pinyin "dict=$CHINESE_PINYIN_DICT" "${pinyin_options[@]}")
    [[ $stack == pinyin-core ]] && args+=("$model" core=1 engine=pinyin "dict=$CHINESE_PINYIN_DICT" "${options[@]}" "${pinyin_options[@]}")
    cmd=$(printf '%q ' "$build/zhbench" "${args[@]}")
    if [[ $stack == pinyin || $stack == pinyin-core ]]; then
      jobs+=("mkdir -p $(printf '%q' "$user_dir") && $cmd")
    else
      jobs+=("cp -r $(printf '%q' "$work/user") $(printf '%q' "$user_dir") && $cmd")
    fi
  done
done
# Each job runs on one thread (threads=N: N); 16 at a time (CHINESE_JOBS) leave most of the machine to others
# and the latencies steady.
printf '%s\0' "${jobs[@]}" | xargs -0 -P "${CHINESE_JOBS:-16}" -I{} bash -c '{} 2>>"$0/run.log"' "$out"
python3 -I $here/score.py "$out" ${dev:+"$dev"} > "$out/summary.json"
