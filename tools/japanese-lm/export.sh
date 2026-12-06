#!/usr/bin/env bash
# Converts a Japanese checkpoint (train.py) to a Q8_0 GGUF (~17 MB, fast ARM dot-product kernels
# and close to fp32 parity), reusing tools/english-lm/export.sh.
#
#   tools/japanese-lm/export.sh CKPT_DIR OUT.gguf
LM_VENV=$HOME/scratch/SebType/cache/japanese-lm-venv LM_NAME="SebType Japanese" LM_QUANT=Q8_0 \
  exec "$(dirname "$0")/../english-lm/export.sh" "$@"
