#!/usr/bin/env bash
# Builds the Chinese harness and runs SebType's PinyinEngine (data/chinese/zh.dict, #564) and, given a model,
# PinyinEngine with the model on every set, directly with zero librime dependency, in the build lock and under
# its caps.
#
#   [CHINESE_CORE=1] [CHINESE_PINYIN_DICT=PATH] android/test/chinese-lm/bench.sh RUN_NAME [MODEL.gguf [NAME=VALUE...] [-- NAME=VALUE...]]
#                                    NAME=VALUE: zhbench's options; after --, those a third stack ("gen", the
#                                    model with its own candidates) adds to them. CHINESE_CORE=1 adds the
#                                    keyboard's own code ("core", zhbench's core=1), with the model;
#                                    CHINESE_REF=REF.gguf with it, that code with REF too ("ref": run.sh's bar).
#                                    CHINESE_PINYIN_DICT defaults to data/chinese/zh.dict.
#                                    CHINESE_PINYIN_OPTIONS adds extra zhbench options to every stack.
#   [CHINESE_CORE=1|only|pinyin-only] [CHINESE_PINYIN_DICT=PATH] android/test/chinese-lm/bench.sh --dev DEV_DIR OUT_DIR [MODEL.gguf [NAME=VALUE...]]
#                                    runs on the dev sets in DEV_DIR (tune.py, tools/chinese-lm/select.sh), with
#                                    score.py's OUT_DIR/summary.json. CHINESE_CORE=only|pinyin-only runs core
#                                    alone. Pass coreDump=1 to dump core's features for tune.py --core without
#                                    affecting select.sh's dump=1.
#
# Writes each stack's results per set and score.py's summary to ~/scratch/SebType/<issue>/chinese/RUN_NAME/
# and prints the results' paths, the summary's last.
set -euo pipefail
cd "$(dirname "$0")/../../.."
source tools/lib.sh
here=android/test/chinese-lm

if [[ ! ${CHINESE_IN_LOCK:-} ]]; then
  dict=${CHINESE_PINYIN_DICT:-data/chinese/zh.dict}
  dict_real=$(realpath -e "$dict") || { echo "preflight: CHINESE_PINYIN_DICT not found: $dict" >&2; exit 1; }
  # llama.cpp (MIT) is fetched at its pinned commit out here, before the build lock.
  llama=$(engines/sebtype-lm/fetch-llama.sh)
  # Only the results' paths go to stdout: each set's, which score.py --compare reads, and the summary's last.
  build_lock 120 chinese-harness env CHINESE_IN_LOCK=1 ISSUE="${ISSUE:-}" LLAMA_DIR="$llama" \
    CHINESE_CORE="${CHINESE_CORE:-}" CHINESE_REF="${CHINESE_REF:-}" CHINESE_REF_BEAM="${CHINESE_REF_BEAM:-}" \
    CHINESE_PINYIN_DICT="$dict_real" CHINESE_PINYIN_OPTIONS="${CHINESE_PINYIN_OPTIONS:-}" \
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
dict=${CHINESE_PINYIN_DICT:-data/chinese/zh.dict}
if [[ ! -s $dict ]]; then
  echo "preflight: CHINESE_PINYIN_DICT not found: $dict" >&2
  exit 1
fi
if [[ $dev && ( ${CHINESE_CORE:-} == only || ${CHINESE_CORE:-} == pinyin-only ) && ! $model ]]; then
  echo "preflight: CHINESE_CORE=${CHINESE_CORE} requires a model" >&2
  exit 1
fi
mkdir -p "$out"
rm -f "$out"/*.tsv "$out"/*.keys "$out"/*.dump
work=$(mktemp -d "$SCRATCH/cache/chinese-bench.XXXXXX")
trap 'rm -rf "$work"' EXIT
# The build stays between runs (tune.py runs the dev sets many times), one per checkout: CMake ties a build
# folder to its source folder.
build=$TASK_OUT/chinese/build-$(pwd -P | sha256sum | head -c 8)

cmake -S $here -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DLLAMA_DIR="$LLAMA_DIR" > "$out/build.log"
ninja -C "$build" -j "$BUILD_JOBS" zhbench zh_lm_test >> "$out/build.log"
[[ $model ]] && "$build/zh_lm_test" "$model" | tee -a "$out/test.log" >&2
[[ ${CHINESE_REF:-} ]] && "$build/zh_lm_test" "$CHINESE_REF" | tee -a "$out/test.log" >&2

# Fixed UTC clock for PinyinEngine's date/time shortcuts (#564): otherwise wall-clock time changes
# sj/dt/ts/xq/rq/nl candidates between runs.
export TZ=UTC SEBTYPE_PINYIN_FIXED_TIME=1735689600

read -ra pinyin_options <<< "${CHINESE_PINYIN_OPTIONS:-}"

if [[ $dev ]]; then sets=("$dev"/dev-*.tsv); else sets=($here/sets/*.tsv); fi
stacks=(pinyin)
[[ $model ]] && stacks+=(model)
((${#gen[@]})) && stacks+=(gen)
[[ $model && ${CHINESE_CORE:-} ]] && stacks+=(core)
[[ $model && ${CHINESE_CORE:-} && ${CHINESE_REF:-} ]] && stacks+=(ref)
if [[ $dev ]]; then
  if [[ ${CHINESE_CORE:-} == only || ${CHINESE_CORE:-} == pinyin-only ]]; then
    stacks=(core)
  elif [[ ! $model ]]; then
    stacks=(pinyin)
  else
    stacks=(model ${CHINESE_CORE:+core})
  fi
fi

jobs=()
# Set by set, the stacks taking turns, so the stacks' latencies are measured under the same load.
for set in "${sets[@]}"; do
  for stack in "${stacks[@]}"; do
    [[ $set == *wikinews-articles.tsv ]] && continue
    name=$(basename "$set" .tsv)
    user_dir="$work/user-$stack-$name"
    set_opts=()
    case $name in
      fuzzy-exact|fuzzy-chat|fuzzy-news|dev-fuzzy-chat|dev-fuzzy-news) set_opts+=(fuzzyMask=4095) ;;
    esac
    args=("$dict" "$user_dir" "$set" "$out/$stack.$name.tsv")
    [[ $stack == pinyin ]] && args+=("${set_opts[@]}" "${pinyin_options[@]}")
    [[ $stack == model ]] && args+=("$model" "${options[@]}" "${set_opts[@]}" "${pinyin_options[@]}")
    [[ $stack == gen ]] && args+=("$model" "${options[@]}" "${gen[@]}" "${set_opts[@]}" "${pinyin_options[@]}")
    [[ $stack == core ]] && args+=("$model" core=1 "${options[@]}" "${set_opts[@]}" "${pinyin_options[@]}")
    [[ $stack == ref ]] && args+=("$CHINESE_REF" core=1 "${options[@]}" ${CHINESE_REF_BEAM:+generate="$CHINESE_REF_BEAM"} "${set_opts[@]}" "${pinyin_options[@]}")
    cmd=$(printf '%q ' "$build/zhbench" "${args[@]}")
    jobs+=("mkdir -p $(printf '%q' "$user_dir") && $cmd")
  done
done
# Each job runs on one thread (threads=N: N); 16 at a time (CHINESE_JOBS) leave most of the machine to others
# and the latencies steady.
printf '%s\0' "${jobs[@]}" | xargs -0 -P "${CHINESE_JOBS:-16}" -I{} bash -c '{} 2>>"$0/run.log"' "$out"
python3 -I $here/score.py "$out" ${dev:+"$dev"} > "$out/summary.json"
