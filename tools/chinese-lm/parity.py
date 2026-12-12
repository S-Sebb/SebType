"""Checks an exported Chinese .sblm model against its SebType-Next checkpoint (#557, #790): the scores
the phone's scorer gave PinyinEngine's candidates on a dev set (zhbench's dump=1, through sebtype-rt:
engines/sebtype-lm/zh_lm.cpp's score()) against the checkpoint's own (in Q4_0 body + Q4_0 N-gram +
Q8_0 emb fake-quant mode) for the same examples, on CPU.

  parity.py CKPT.pt_OR_DIR SET.tsv SET.dump [ITEMS] [TOKENIZER.model]

Exits 1 if the median difference is over MEDIAN nats, or if the two put another candidate first in more
than TOP_MISS of the items.
"""

from __future__ import annotations

import statistics
import sys
from pathlib import Path

import sentencepiece as spm
import torch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "sebtype-lm"))
from sebtype_next import load_checkpoint, set_quant_mode

MEDIAN, TOP_MISS = 0.15, 0.01
CONTEXT_CHARS, MAX_LETTERS = 64, 64  # zh_lm.cpp's


def _find_tokenizer(ckpt_path: str, explicit: str | None = None) -> Path:
    if explicit:
        return Path(explicit)
    p = Path(ckpt_path)
    base = p if p.is_dir() else p.parent
    for cand in (
        base / "tokenizer.model",
        base.parent / "tokenizer.model",
        base.parent.parent / "data/tokenizer.model",
    ):
        if cand.is_file():
            return cand
    raise FileNotFoundError(f"Could not locate tokenizer.model beside {ckpt_path}")


def main(ckpt, set_path, dump_path, items=200, tokenizer=None):
    torch.set_num_threads(8)
    tok_path = _find_tokenizer(ckpt, tokenizer)
    sp = spm.SentencePieceProcessor(model_file=str(tok_path))
    model, _ = load_checkpoint(ckpt, map_location="cpu")
    model.eval()
    set_quant_mode(model, "q4_0", "q8_0", "q4_0")
    T, S, E, B = (sp.piece_to_id(p) for p in ("<T>", "<S>", "<E>", "<B>"))

    def tokens(text):
        """zh_lm.cpp's tokenize(): a piece per character, or its bytes'."""
        out = []
        for ch in text:
            p = sp.piece_to_id("▁" if ch == " " else ch)
            out += (
                [p]
                if p != sp.unk_id()
                else [sp.piece_to_id(f"<0x{b:02X}>") for b in ch.encode()]
            )
        return out

    rows = open(set_path, encoding="utf-8").read().splitlines()[: int(items)]
    scored = {}
    for line in open(dump_path, encoding="utf-8"):
        item, rank, lp, text = line.rstrip("\n").split("\t", 3)
        if int(item) < len(rows) and int(rank) >= 0:
            scored.setdefault(int(item), []).append((text, float(lp)))
    diffs, firsts = [], []
    for i, (ctx, typed, *_) in enumerate(r.split("\t") for r in rows):
        line = ctx.rsplit("\n", 1)[-1]
        prefix = [sp.bos_id()] + tokens(line[-CONTEXT_CHARS:])[-CONTEXT_CHARS:] + [T]
        prefix += [
            sp.piece_to_id(c) for c in typed[:MAX_LETTERS] if "a" <= c <= "z"
        ] + [S]
        pairs = []
        for text, lp in scored.get(i, []):
            ids = tokens(text) + [E]
            with torch.no_grad():
                full_logits, _ = model(torch.tensor([prefix + ids], dtype=torch.long))
                logits = full_logits[0, len(prefix) - 1 :].float()
            # As score(): each token against the others but <B>, and <B>'s logit for the word ending at <E>.
            norm = torch.cat([logits[:, :B], logits[:, B + 1 :]], 1).logsumexp(-1)
            ours = sum(logits[j, t].item() - norm[j].item() for j, t in enumerate(ids))
            ours += torch.nn.functional.logsigmoid(logits[len(ids) - 1, B]).item()
            pairs.append((ours, lp))
            if lp != float("-inf"):
                diffs.append(abs(ours - lp))
        if len(pairs) > 1:
            firsts.append(max(pairs)[1] == max(lp for _, lp in pairs))
    median, worst = statistics.median(diffs), max(diffs)
    miss = firsts.count(False)
    print(
        f"parity: {len(diffs)} scores of {len(scored)} items, median difference {median:.3f}, largest {worst:.3f} nats;"
        f" another first in {miss} of {len(firsts)} items"
    )
    return median <= MEDIAN and miss <= TOP_MISS * len(firsts)


if __name__ == "__main__":
    sys.exit(0 if main(*sys.argv[1:]) else 1)
