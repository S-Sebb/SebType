#!/usr/bin/env bash
# Exports a SebType-Next Chinese checkpoint (.pt + tokenizer.model) to .sblm via tools/sebtype-lm/export_sblm.py.
#
#   tools/chinese-lm/export.sh CKPT.pt TOKENIZER.model OUT.sblm
set -euo pipefail
venv=${LM_VENV:-$HOME/scratch/SebType/cache/chinese-lm-venv}
exec "$venv/bin/python" "$(dirname "$0")/../sebtype-lm/export_sblm.py" \
  --ckpt "$1" --tokenizer "$2" --out "$3" --verify
