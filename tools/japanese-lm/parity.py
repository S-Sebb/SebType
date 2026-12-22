"""Checks an exported Japanese .sblm model (through crates/sebtype-lm/src/ja_lm.rs via ja_lm_test)
against its SebType-Next PyTorch checkpoint (in Q4_0 body + Q4_0 N-gram + Q8_0 emb fake-quant mode)
on CPU (#565, #790, #870).

  parity.py CKPT.pt_OR_DIR SBLM_PATH [JA_LM_TEST_BIN] [TOKENIZER.model]

If JA_LM_TEST_BIN is omitted or "-", defaults to ${CARGO_TARGET_DIR:-<repo>/target}/release/ja_lm_test (built with
`cargo build --release --locked -p sebtype-bench --bin ja_lm_test`).

Verifies:
1. Conditional score() parity across homophones, hiragana-stay greetings, katakana, partial
   romaji, prefix completion, a multi-line >64-char context, and a <0xXX> byte-fallback char.
2. Plain-text plain() parity against PyTorch (no <T>/<S>/<E>/<B>).
"""

from __future__ import annotations

import os
import statistics
import subprocess
import sys
from pathlib import Path

import sentencepiece as spm
import torch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "sebtype-lm"))
from sebtype_next import load_checkpoint, set_quant_mode

MEDIAN = 0.15
TOP_MISS = 0.05
TIE_MARGIN = 0.10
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
    # Hiragana-stay greetings & everyday Japanese
    ("それが一番大切な", "こと", ["こと", "事", "琴"]),
    ("本当に", "ありがとう", ["ありがとう", "有難う", "有り難う"]),
    (
        "いつも本当に",
        "ありがとうございます",
        ["ありがとうございます", "有難うございます"],
    ),
    ("皆さん、", "おはようございます", ["おはようございます", "お早うございます"]),
    ("どうぞ", "よろしくお願いします", ["よろしくお願いします", "宜しくお願いします"]),
    ("ここをみて", "ください", ["ください", "下さい"]),
    ("日本語を", "べんきょうする", ["勉強する", "勉強為る", "べんきょうする"]),
    # Katakana loanwords
    ("新しい", "すまーとふぉん", ["スマートフォン", "すまーとふぉん"]),
    ("最新の", "こんぴゅーたー", ["コンピューター", "こんぴゅーたー"]),
    ("毎日", "こーひー", ["コーヒー", "こーひー"]),
    # Partial romaji tail
    ("これは", "にほんg", ["日本語", "日本"]),
    # Prefix completion
    ("東京から", "しんかん", ["新幹線", "新館", "親韓"]),
    # Multi-line >64-char context (final line is 78 chars > CONTEXT_CHARS=64; tests newline split & truncation parity)
    (
        "前の行のテキストは切り捨てられるべきです。\n"
        + "今日はとても穏やかな晴天で、朝の散歩のあとに駅前の喫茶店で温かい紅茶とトーストを注文して新聞を読みながらゆっくりと時間を過ごしていました。これから毎日日本語を",
        "べんきょうする",
        ["勉強する", "べんきょうする"],
    ),
    # <0xXX> byte-fallback character probe (emoji 🍣 and rare CJK Ext-B 𠀋 outside 5,500 vocab)
    ("今日は🍣を食べたあとで", "にほんご", ["日本語", "にほんご"]),
    ("珍しい字の𠀋と", "はし", ["橋", "端", "箸"]),
]

PLAIN_PROBES = [
    ("音楽を", ["聴く", "聞く", "効く"]),
    ("いつも本当に", ["ありがとうございます", "有難うございます"]),
    ("今日は🍣を食べて", ["美味しい", "嬉しい"]),
    (
        "最初の行は無視される。\n"
        + "長い前文が六十四文字を超えて続く場合でも末尾の文脈だけが正しく切り出されるはずなので、少し長めの自然な日本語の文章をここに書いて確認します。これから毎日日本語を",
        ["勉強する", "学習する"],
    ),
]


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


def _escape_nl(s: str) -> str:
    return s.replace("\n", "\\n")


def run_sblm(sblm_path: str, ja_lm_test: str, probes=PROBES) -> list[list[float]]:
    inp = "".join(
        f"{_escape_nl(ctx)}\t{typed}\t{'|'.join(cands)}\n"
        for ctx, typed, cands in probes
    )
    res = subprocess.run(
        [ja_lm_test, "--score", sblm_path],
        input=inp,
        text=True,
        capture_output=True,
        check=True,
    )
    out = [
        [float(x) for x in line.split("\t")]
        for line in res.stdout.splitlines()
        if line.strip()
    ]
    if len(out) != len(probes):
        raise RuntimeError(f"expected {len(probes)} score lines, got {len(out)}")
    return out


def run_sblm_plain(
    sblm_path: str, ja_lm_test: str, probes=PLAIN_PROBES
) -> list[list[float]]:
    inp = "".join(f"{_escape_nl(ctx)}\t{'|'.join(cands)}\n" for ctx, cands in probes)
    res = subprocess.run(
        [ja_lm_test, "--plain", sblm_path],
        input=inp,
        text=True,
        capture_output=True,
        check=True,
    )
    out = [
        [float(x) for x in line.split("\t")]
        for line in res.stdout.splitlines()
        if line.strip()
    ]
    if len(out) != len(probes):
        raise RuntimeError(f"expected {len(probes)} plain lines, got {len(out)}")
    return out


REPO_ROOT = Path(__file__).resolve().parents[2]


def _default_ja_lm_test() -> Path:
    target_dir = os.environ.get("CARGO_TARGET_DIR")
    base = Path(target_dir) if target_dir else (REPO_ROOT / "target")
    return base / "release/ja_lm_test"


def main(
    ckpt: str,
    sblm_path: str,
    ja_lm_test: str | None = None,
    tokenizer: str | None = None,
) -> bool:
    if not ja_lm_test or ja_lm_test == "-":
        ja_lm_test = str(_default_ja_lm_test())
    torch.set_num_threads(8)
    tok_path = _find_tokenizer(ckpt, tokenizer)
    sp = spm.SentencePieceProcessor(model_file=str(tok_path))
    model, _ = load_checkpoint(ckpt, map_location="cpu")
    model.eval()
    set_quant_mode(model, "q4_0", "q8_0", "q4_0")
    T, S, E, B = (sp.piece_to_id(p) for p in ("<T>", "<S>", "<E>", "<B>"))

    # Confirm byte-fallback probes actually exercise <0xXX> fallback tokens, and multiline probes exceed 64 chars
    for fb_ch in ("🍣", "𠀋"):
        assert sp.piece_to_id(fb_ch) == sp.unk_id(), f"{fb_ch} unexpectedly in vocab"
    assert any(
        "\n" in ctx and len(ctx.rsplit("\n", 1)[-1]) > CONTEXT_CHARS
        for ctx, _, _ in PROBES
    )
    assert any(
        "\n" in ctx and len(ctx.rsplit("\n", 1)[-1]) > CONTEXT_CHARS
        for ctx, _ in PLAIN_PROBES
    )

    # 1. Conditional score() parity
    sblm_scores = run_sblm(sblm_path, ja_lm_test)
    diffs, misses = [], 0
    for (ctx, typed, cands), g_scores in zip(PROBES, sblm_scores):
        line = ctx.rsplit("\n", 1)[-1]
        ctx_toks = tokenize_sp(sp, line[-CONTEXT_CHARS:])[-CONTEXT_CHARS:]
        typ_toks = tokenize_sp(sp, filter_typed(typed))[:MAX_INPUT]
        prefix = [sp.bos_id()] + ctx_toks + [T] + typ_toks + [S]
        pt_scores = []
        for text, glp in zip(cands, g_scores):
            ids = tokenize_sp(sp, text) + [E]
            with torch.no_grad():
                full_logits, _ = model(torch.tensor([prefix + ids], dtype=torch.long))
                logits = full_logits[0, len(prefix) - 1 :].float()
            norm = torch.cat([logits[:, :B], logits[:, B + 1 :]], 1).logsumexp(-1)
            ours = sum(
                logits[j, tok].item() - norm[j].item() for j, tok in enumerate(ids)
            )
            ours += torch.nn.functional.logsigmoid(logits[len(ids) - 1, B]).item()
            pt_scores.append(ours)
            diffs.append(abs(ours - glp))
        pt_order = sorted(range(len(cands)), key=lambda i: pt_scores[i], reverse=True)
        g_best = max(range(len(cands)), key=lambda i: g_scores[i])
        margin = (
            pt_scores[pt_order[0]] - pt_scores[pt_order[1]] if len(cands) > 1 else 99.0
        )
        if pt_order[0] != g_best and margin > TIE_MARGIN:
            misses += 1
            print(
                f"  MISMATCH ({ctx[-16:]} | {typed}): pt={cands[pt_order[0]]} ({pt_scores[pt_order[0]]:.2f}) "
                f"vs sblm={cands[g_best]} ({g_scores[g_best]:.2f})"
            )

    # 2. Plain-text plain() parity
    sblm_plain = run_sblm_plain(sblm_path, ja_lm_test)
    plain_diffs = []
    for (ctx, cands), g_scores in zip(PLAIN_PROBES, sblm_plain):
        line = ctx.rsplit("\n", 1)[-1]
        ctx_toks = tokenize_sp(sp, line[-CONTEXT_CHARS:])[-CONTEXT_CHARS:]
        prefix = [sp.bos_id()] + ctx_toks
        for text, glp in zip(cands, g_scores):
            ids = tokenize_sp(sp, text)
            with torch.no_grad():
                full_logits, _ = model(torch.tensor([prefix + ids], dtype=torch.long))
                logits = full_logits[0, len(prefix) - 1 : -1].float()
            norm = torch.cat([logits[:, :B], logits[:, B + 1 :]], 1).logsumexp(-1)
            ours = sum(
                logits[j, tok].item() - norm[j].item() for j, tok in enumerate(ids)
            )
            plain_diffs.append(abs(ours - glp))

    median, worst = statistics.median(diffs), max(diffs)
    p_med, p_max = statistics.median(plain_diffs), max(plain_diffs)
    print(
        f"parity score(): {len(diffs)} scores across {len(PROBES)} probes (incl. multiline >64 & <0xXX> fallback), "
        f"median diff {median:.4f}, max diff {worst:.4f} nats; top-1 mismatches (margin>{TIE_MARGIN}): {misses}/{len(PROBES)}"
    )
    print(
        f"parity plain(): {len(plain_diffs)} scores across {len(PLAIN_PROBES)} probes, "
        f"median diff {p_med:.4f}, max diff {p_max:.4f} nats"
    )
    return median <= MEDIAN and p_med <= MEDIAN and misses <= TOP_MISS * len(PROBES)


if __name__ == "__main__":
    sys.exit(0 if main(*sys.argv[1:5]) else 1)
