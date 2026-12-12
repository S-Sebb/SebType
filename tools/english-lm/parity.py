"""Checks an exported English .sblm model against its SebType-Next checkpoint: the log probabilities
the phone's scorer gave on a dev set (dev.sh's SET.dump, through sebtype-rt) against the checkpoint's
own (in Q4_0 body + Q4_0 N-gram + Q8_0 emb fake-quant mode) for the same tokens, on CPU.

  parity.py CKPT.pt_OR_DIR SET.tsv SET.dump [ITEMS]     (default every item)

dev.sh runs it on dev_sets.py's parity.tsv, which has capital targets, empty contexts, contractions typed
bare, bare forms that are words too and contexts longer than the phone's window; their counts are printed.

Exits 1 if the median difference is over MEDIAN or the largest over WORST nats.
"""

from __future__ import annotations

import statistics
import sys
from pathlib import Path

import torch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "sebtype-lm"))
from sebtype_next import load_checkpoint, set_quant_mode

MEDIAN, WORST = 0.15, 1.5
CONTEXT_CHARS = 300  # sebtype_lm.cpp's


def main(ckpt, set_path, dump_path, items=None):
    torch.set_num_threads(8)
    model, _ = load_checkpoint(ckpt, map_location="cpu")
    model.eval()
    set_quant_mode(model, "q4_0", "q8_0", "q4_0")
    rows = [
        l.split("\t") for l in open(set_path, encoding="utf-8").read().splitlines()
    ][: int(items or 1e9)]
    print(
        "parity items:",
        len(rows),
        "capital targets",
        sum(r[2][:1].isupper() for r in rows),
        "empty contexts",
        sum(not r[0] for r in rows),
        "contractions typed bare",
        sum("'" in r[2] and "'" not in r[1] for r in rows),
        "typed words kept",
        sum(r[1] == r[2] for r in rows),
        "contexts over the window",
        sum(len(r[0].split("\n")[-1].rstrip(" ")) > CONTEXT_CHARS for r in rows),
    )
    dump = [l.rstrip("\n").split("\t") for l in open(dump_path, encoding="utf-8")]
    diffs, i = [], 0
    for ctx, typed, *_ in rows:
        while not (dump[i][0] == ctx and dump[i][1] == typed):  # the item's last key
            i += 1
        d = dump[i]
        i += 1
        # The tokens score() read, as sebtype.cpp dumps them: the prompt up to the hint's <S>, then per word its
        # pieces. Rebuilt here instead, they missed score()'s folding and small letters ("I FÉEL ILL", #568).
        prompt = [int(t) for t in d[4].split()]
        for k in range(5, len(d), 6):  # sebtype.cpp's columns
            ids = [int(t) for t in d[k + 5].split()]
            if not ids:  # a word with no pieces (an emoji), which score() doesn't read
                continue
            with torch.no_grad():
                logits, _ = model(torch.tensor([prompt + ids], dtype=torch.long))
                lsm = logits[0].float().log_softmax(-1)
            lp = sum(lsm[len(prompt) - 1 + j, t].item() for j, t in enumerate(ids))
            diffs.append(abs(lp - float(d[k + 4])))
    median, worst = statistics.median(diffs), max(diffs)
    print(
        f"parity: {len(diffs)} scores, median |difference| {median:.3f}, largest {worst:.3f} nats"
    )
    return median <= MEDIAN and worst <= WORST


if __name__ == "__main__":
    sys.exit(0 if main(*sys.argv[1:]) else 1)
