#!/usr/bin/env bash
# Chooses a SebType-Next run's checkpoint on the dev sets: exports each .pt checkpoint (step-*.pt,
# ckpt_step_*.pt, avg3.pt) via export.sh, runs dev.sh on it and prints tune.py's gain at the shipped
# weights and the next-word top 3 per checkpoint, then the best:
# the highest gain among the checkpoints whose next-chat, next-news and next-texts top 3 are each within
# NEXT_MARGIN points of the best checkpoint's on that set (the gain counts typos only). On yanglab16.
#
#   tools/english-lm/select.sh RUN_DIR NAME
set -euo pipefail
run=$1 name=$2
here=$(dirname "$0")
NEXT_MARGIN=1
mkdir -p "$run/select"
results=$run/select/results.txt
: > "$results"
ckpt_dir=$run/ckpt/$name
tok=$ckpt_dir/tokenizer.model
[[ -s $tok ]] || tok=$run/data/tokenizer.model
shopt -s nullglob
ckpts=("$ckpt_dir"/step-*.pt "$ckpt_dir"/ckpt_step_*.pt "$ckpt_dir"/avg3.pt)
shopt -u nullglob
for ckpt in "${ckpts[@]}"; do
  [[ -s $ckpt ]] || continue
  stem=$(basename "$ckpt" .pt)
  sblm=$run/select/$stem.sblm
  rm -f "$sblm.log"
  # A checkpoint that fails (a save cut short, an export off its checkpoint) is skipped; the others still run.
  if ! "$here/export.sh" "$ckpt" "$tok" "$sblm" > "$sblm.export.txt" 2>&1; then
    echo "select.sh: export failed on $ckpt, skipped; the end of its output and of $sblm.log:" >&2
    tail -n 5 "$sblm.export.txt" "$sblm.log" >&2 2> /dev/null || true
    continue
  fi
  if ! "$here/dev.sh" "$run" "$sblm" "$ckpt" > "$sblm.dev.txt" 2>&1; then
    echo "select.sh: dev.sh failed on $ckpt, skipped; the end of $sblm.dev.txt:" >&2
    tail -n 20 "$sblm.dev.txt" >&2 || true
    continue
  fi
  line="$stem $(sed -n 's/^GAIN \([^ ]*\).*/\1/p' "$sblm.dev.txt") $(sed -n 's/^NEXT //p' "$sblm.dev.txt")"
  echo "$line" | tee -a "$results"
done
# Each line: checkpoint, gain, next-chat, next-news, next-texts top 3. The bests of the three sets may be
# different checkpoints', so none may be within the margin of all three: then there is no choice to make here.
awk -v m=$NEXT_MARGIN '
  function is_num(x) { return x ~ /^[+-]?([0-9]+([.][0-9]*)?|[.][0-9]+)([eE][+-]?[0-9]+)?$/ }
  {
    if (NF != 5) {
      print "select.sh: expected 5 fields on line " NR ", got " NF ": " $0 > "/dev/stderr"
      bad = 1; exit 1
    }
    for (k = 2; k <= 5; k++) {
      if (!is_num($k)) {
        print "select.sh: non-numeric field " k " on line " NR ": " $0 > "/dev/stderr"
        bad = 1; exit 1
      }
    }
    name[NR] = $1; for (k = 2; k <= 5; k++) v[NR, k] = $k + 0
    for (k = 3; k <= 5; k++) if (NR == 1 || v[NR, k] > top[k]) top[k] = v[NR, k]
  }
  END {
    if (bad) exit 1
    best = 0
    for (i = 1; i <= NR; i++) {
      ok = 1
      for (k = 3; k <= 5; k++) if (v[i, k] < top[k] - m) ok = 0
      if (!ok) print name[i] ": next-word top 3 more than " m " point(s) below the best, left out"
      else if (!best || v[i, 2] > v[best, 2]) best = i
    }
    if (!NR) { print "select.sh: no checkpoint was evaluated" > "/dev/stderr"; exit 1 }
    if (!best) {
      print "select.sh: no checkpoint is within " m " point(s) of the best next-word top 3 on every set" > "/dev/stderr"
      exit 1
    }
    print "best: " name[best] " (gain " v[best, 2] ")" }' "$results"
