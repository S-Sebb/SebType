#!/usr/bin/env bash
# Exports a SebType-Next Japanese checkpoint (.pt + tokenizer.model) to .sblm via tools/sebtype-lm/export_sblm.py.
#
#   tools/japanese-lm/export.sh CKPT.pt TOKENIZER.model OUT.sblm
set -euo pipefail
venv=${LM_VENV:-$HOME/scratch/SebType/cache/japanese-lm-venv}
exec "$venv/bin/python" "$(dirname "$0")/../sebtype-lm/export_sblm.py" \
  --ckpt "$1" --tokenizer "$2" --out "$3" --verify
