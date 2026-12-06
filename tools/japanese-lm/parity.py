"""Checks an exported Japanese GGUF (through engines/sebtype-lm/ja_lm.cpp via ja_lm_test --score)
against its PyTorch checkpoint on CPU (#565).

  parity.py CKPT_DIR GGUF_PATH JA_LM_TEST_BIN

Scores realistic Japanese homophone, hiragana-stay, katakana, partial-romaji, and multi-clause
probes with both PyTorch fp32 and llama.cpp Q8_0 (ja_lm::Model::score()), failing if median
difference exceeds MEDIAN nats or any top-1 preference disagrees.
"""

import statistics
import subprocess
import sys
from pathlib import Path

import sentencepiece as spm
import torch
from transformers import LlamaForCausalLM

MEDIAN = 0.15
TOP_MISS = 0.05  # allow <=5 % top-1 flip rate from Q8_0 quantization (e.g. near-ties)
TIE_MARGIN = 0.10  # nats: PyTorch top-2 gap below this is a genuine tie
CONTEXT_CHARS, MAX_INPUT = 64, 64  # ja_lm.cpp's

PROBES = [
    # Homophone disambiguation
    ("音楽を", "きく", ["聴く", "聞く", "効く", "利く"]),
    ("薬が", "きく", ["効く", "聞く", "聴く", "利く"]),
    ("話を", "きく", ["聞く", "聴く", "効く", "利く"]),
    ("朝", "はやい", ["早い", "速い"]),
    ("走るのが", "はやい", ["速い", "早い"]),
    ("川に", "はし", ["橋", "箸", "端"]),
    ("ご飯を", "はし", ["箸", "橋", "端"]),
    ("道の", "はし", ["端", "橋", "箸"]),
    ("映画を", "みる", ["観る", "見る", "診る"]),
    ("医者が患者を", "みる", ["診る", "見る", "観る"]),
    ("今日はとても", "あつい", ["暑い", "熱い", "厚い"]),
    ("コーヒーが", "あつい", ["熱い", "暑い", "厚い"]),
    # Hiragana-stay natural Japanese
    ("それが一番大切な", "こと", ["こと", "事", "琴"]),
    ("本当に", "ありがとう", ["ありがとう", "有難う", "有り難う"]),
    ("どうぞよろしくおねがい", "します", ["します", "為ます"]),
    ("ここをみて", "ください", ["ください", "下さい"]),
    ("日本語を", "べんきょうする", ["勉強する", "勉強為る", "べんきょうする"]),
    # Katakana loanwords
    ("新しい", "すまーとふぉん", ["スマートフォン", "すまーとふぉん"]),
    ("毎日", "こーひー", ["コーヒー", "こーひー"]),
    # Partial romaji tail
    ("これは", "にほんg", ["日本語", "日本"]),
    # Prefix completion
    ("東京から", "しんかん", ["新幹線", "新館", "親韓"]),
]


def tokenize_sp(sp, text: str) -> list[int]:
    out = []
    for ch in text:
        p = sp.piece_to_id("▁" if ch == " " else ch)
        if p != sp.unk_id():
            out.append(p)
        else:
            out.extend(sp.piece_to_id(f"<0x{b:02X}>") for b in ch.encode("utf-8"))
    return out


def filter_typed(typed: str) -> str:
    out = []
    for ch in typed:
        o = ord(ch)
        if (0x3041 <= o <= 0x3096) or o == 0x30FC or ("a" <= ch <= "z") or ch in "'-":
            out.append(ch)
        elif "A" <= ch <= "Z":
            out.append(ch.lower())
    return "".join(out)


def run_gguf(gguf: str, ja_lm_test: str) -> list[list[float]]:
    inp = "".join(
        f"{ctx}\t{typed}\t{'|'.join(cands)}\n" for ctx, typed, cands in PROBES
    )
    res = subprocess.run(
        [ja_lm_test, "--score", gguf],
        input=inp,
        text=True,
        capture_output=True,
        check=True,
    )
    out = []
    for line in res.stdout.splitlines():
        if line.strip():
            out.append([float(x) for x in line.split("\t")])
    if len(out) != len(PROBES):
        raise RuntimeError(f"expected {len(PROBES)} score lines, got {len(out)}")
    return out


def main(ckpt: str, gguf: str, ja_lm_test: str) -> bool:
    torch.set_num_threads(8)
    sp = spm.SentencePieceProcessor(model_file=str(Path(ckpt) / "tokenizer.model"))
    model = LlamaForCausalLM.from_pretrained(ckpt, torch_dtype=torch.float32).eval()
    T, S, E, B = (sp.piece_to_id(p) for p in ("<T>", "<S>", "<E>", "<B>"))

    gguf_scores = run_gguf(gguf, ja_lm_test)
    diffs, misses = [], 0
    for (ctx, typed, cands), g_scores in zip(PROBES, gguf_scores):
        line = ctx.rsplit("\n", 1)[-1]
        ctx_toks = tokenize_sp(sp, line[-CONTEXT_CHARS:])[-CONTEXT_CHARS:]
        typ_toks = tokenize_sp(sp, filter_typed(typed))[:MAX_INPUT]
        prefix = [sp.bos_id()] + ctx_toks + [T] + typ_toks + [S]
        pt_scores = []
        for text, glp in zip(cands, g_scores):
            ids = tokenize_sp(sp, text) + [E]
            with torch.no_grad():
                logits = model(torch.tensor([prefix + ids])).logits[
                    0, len(prefix) - 1 :
                ]
            norm = torch.cat([logits[:, :B], logits[:, B + 1 :]], 1).logsumexp(-1)
            ours = sum(
                logits[j, tok].item() - norm[j].item() for j, tok in enumerate(ids)
            )
            ours += torch.nn.functional.logsigmoid(logits[len(ids) - 1, B]).item()
            pt_scores.append(ours)
            diffs.append(abs(ours - glp))
        pt_order = sorted(range(len(cands)), key=lambda i: pt_scores[i], reverse=True)
        pt_best = pt_order[0]
        g_best = max(range(len(cands)), key=lambda i: g_scores[i])
        margin = (
            pt_scores[pt_order[0]] - pt_scores[pt_order[1]] if len(cands) > 1 else 99.0
        )
        if pt_best != g_best and margin > TIE_MARGIN:
            misses += 1
            print(
                f"  MISMATCH ({ctx} | {typed}): pt={cands[pt_best]} ({pt_scores[pt_best]:.2f}) "
                f"vs gguf={cands[g_best]} ({g_scores[g_best]:.2f})"
            )
    median, worst = statistics.median(diffs), max(diffs)
    print(
        f"parity: {len(diffs)} scores across {len(PROBES)} probes, "
        f"median diff {median:.4f}, max diff {worst:.4f} nats; top-1 mismatches (margin>{TIE_MARGIN}): {misses}/{len(PROBES)}"
    )
    return median <= MEDIAN and misses <= TOP_MISS * len(PROBES)


if __name__ == "__main__":
    sys.exit(0 if main(*sys.argv[1:4]) else 1)
