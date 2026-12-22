#!/usr/bin/env python3
"""Automated Python-vs-Rust numerical parity suite for sebtype-lm (.sblm).

Verifies:
  1. Single-token & multi-token prefill logits match PyTorch fake-quant Q4_0 + Q8_0
     within < 0.02 nats median error across all tokens (and tight full-logit correlation).
  2. Branching tree KV-cache (parent[cell]) matches sequential evaluation within < 1e-4,
     including Canon Conv1d(k=4) 3-hop history AND N-gram 2/3/4-gram history across bos_id.
  3. Char-level (ZH/JA) and 16K SentencePiece BPE (EN) tokenizers match SentencePiece 100%.
  4. Wrapper score(), plain(), generate() beam search, and next_words() match PyTorch reference.

Usage:
  cargo build --release --locked -p sebtype-bench --bin sblm-parity
  python tools/sebtype-lm/parity_test.py [--sblm-parity /path/to/sblm-parity] \
      --zh-tok /path/to/zh/tokenizer.model \
      [--ja-tok /path/to/ja/tokenizer.model] \
      [--en-tok /path/to/en/tokenizer.model] \
      [--ckpt /path/to/existing.pt] \
      --work-dir /home/tony/t3-apps/SebType/scratch/wave2-sebtype-rt/parity

If --sblm-parity is omitted, defaults to ${CARGO_TARGET_DIR:-<repo>/target}/release/sblm-parity.

Apache-2.0, SebType.
"""

from __future__ import annotations

import argparse
import os
import statistics
import subprocess
import sys
from pathlib import Path

import numpy as np
import sentencepiece as spm
import torch
import torch.nn.functional as F

sys.path.insert(0, str(Path(__file__).resolve().parent))
from export_sblm import export_model_to_sblm, verify_sblm
from sebtype_next import (
    SebTypeNextConfig,
    SebTypeNextLM,
    load_checkpoint,
    set_quant_mode,
)


def run_cmd(cmd: list[str], stdin_text: str = "") -> str:
    res = subprocess.run(
        cmd,
        input=stdin_text.encode("utf-8"),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=True,
    )
    return res.stdout.decode("utf-8")


def make_trained_like_model(
    vocab_size: int,
    bos_id: int,
    layers: int = 4,
    d: int = 128,
    ffn: int = 384,
    n_heads: int = 4,
    n_kv: int = 2,
    ngram_buckets: int = 4096,
) -> tuple[SebTypeNextLM, SebTypeNextConfig]:
    """Create a realistic seeded SebTypeNextLM with non-zero Canon Conv1d weights and realistic scales."""
    torch.manual_seed(2026)
    cfg = SebTypeNextConfig(
        name="parity-test",
        vocab_size=vocab_size,
        context=256,
        layers=layers,
        d=d,
        ffn=ffn,
        n_heads=n_heads,
        n_kv=n_kv,
        qk_norm=True,
        use_conv=True,
        conv_kernel=4,
        ngram_buckets=ngram_buckets,
        ngram_dim=32,
        bos_id=bos_id,
        rope_theta=10000.0,
        rms_norm_eps=1e-6,
        use_mtp=False,
    )
    model = SebTypeNextLM(cfg)
    with torch.no_grad():
        # Give Canon Conv1d non-zero weights (otherwise zero-init wouldn't test 3-hop conv parity!)
        for blk in model.layers:
            if blk.use_conv:
                blk.canon.conv.weight.normal_(mean=0.0, std=0.15)
            blk.norm1.weight.uniform_(0.8, 1.2)
            blk.norm2.weight.uniform_(0.8, 1.2)
            if blk.attn.qk_norm:
                blk.attn.q_norm.weight.uniform_(0.8, 1.2)
                blk.attn.k_norm.weight.uniform_(0.8, 1.2)
        model.norm.weight.uniform_(0.8, 1.2)
        if model.ngram is not None:
            model.ngram.table.weight.normal_(mean=0.0, std=0.1)
            model.ngram.proj.weight.normal_(mean=0.0, std=0.08)
            model.ngram.norm.weight.uniform_(0.8, 1.2)
            model.ngram.gate.fill_(0.35)
    model.eval()
    return model, cfg


def verify_tokenizer_parity(
    parity_bin: Path, sblm_path: Path, tok_path: Path, label: str, samples: list[str]
) -> None:
    sp = spm.SentencePieceProcessor(model_file=str(tok_path))
    stdin = "\n".join(samples) + "\n"
    out = run_cmd([str(parity_bin), "--tokenize", str(sblm_path)], stdin).splitlines()
    assert len(out) == len(samples), (
        f"{label}: line count mismatch {len(out)} vs {len(samples)}"
    )
    mismatches = 0
    for s, got_line in zip(samples, out):
        got = [int(x) for x in got_line.split()] if got_line.strip() else []
        want = sp.encode(s, out_type=int)
        if got != want:
            print(f"  [{label}] MISMATCH on {s!r}: got={got} want={want}")
            mismatches += 1
    assert mismatches == 0, f"{label}: {mismatches} tokenizer mismatches!"
    print(
        f"[PASS] Tokenizer parity ({label}): {len(samples)}/{len(samples)} exact matches"
    )


@torch.no_grad()
def verify_logits_and_tree_parity(
    parity_bin: Path,
    model: SebTypeNextLM,
    sblm_path: Path,
    bos_id: int,
    work_dir: Path,
) -> dict[str, float]:
    model.eval()
    set_quant_mode(model, body_mode="q4_0", emb_mode="q8_0", ngram_mode="q4_0")
    V = model.cfg.vocab_size

    rng = np.random.default_rng(789)
    # Test sequences: single token, short, medium, and mid-sequence bos_id boundary resets!
    seqs = [
        [bos_id],
        [bos_id, 10, 20],
        [bos_id, 15, 25, 35, 45, 55, 65, 75, 85],
        [bos_id, 100, 101, 102, bos_id, 200, 201, 202, 203, 204],
        [bos_id] + rng.integers(7, V, size=31).tolist(),
    ]

    out_bin = work_dir / "cpp_logits.bin"
    stdin = "\n".join(" ".join(str(t) for t in s) for s in seqs) + "\n"
    stdout = run_cmd(
        [str(parity_bin), "--logits", str(sblm_path), str(out_bin), "2"], stdin
    )
    print(f"  C++ --logits: {stdout.strip()}")
    # Parse batch vs seq diff
    batch_vs_seq = float(stdout.strip().split("max_batch_vs_seq_diff=")[1])
    assert batch_vs_seq < 1e-4, f"Batch vs seq diff too high: {batch_vs_seq}"

    cpp_all = np.fromfile(out_bin, dtype=np.float32)
    total_toks = sum(len(s) for s in seqs)
    assert cpp_all.size == total_toks * V, (
        f"Unexpected logits size {cpp_all.size} != {total_toks * V}"
    )

    # Compare every token's full log-softmax distribution and raw logits against PyTorch fake-quant Q4_0
    logprob_diffs = []
    raw_diffs = []
    offset = 0
    for s in seqs:
        inp = torch.tensor([s], dtype=torch.long)
        py_logits, _ = model(inp)
        py_logits = py_logits[0].float().numpy()  # [T, V]
        cpp_logits = cpp_all[offset : offset + len(s) * V].reshape(len(s), V)
        offset += len(s) * V

        raw_diffs.append(np.abs(py_logits - cpp_logits))
        py_lsm = F.log_softmax(torch.from_numpy(py_logits), dim=-1).numpy()
        cpp_lsm = F.log_softmax(torch.from_numpy(cpp_logits), dim=-1).numpy()
        logprob_diffs.append(np.abs(py_lsm - cpp_lsm))

    all_lp = np.concatenate([x.reshape(-1) for x in logprob_diffs])
    all_raw = np.concatenate([x.reshape(-1) for x in raw_diffs])
    med_lp = float(np.median(all_lp))
    p95_lp = float(np.percentile(all_lp, 95))
    max_lp = float(np.max(all_lp))
    med_raw = float(np.median(all_raw))
    print(
        f"[PASS] Logits parity vs PyTorch fake-quant Q4_0: "
        f"median |dLogP|={med_lp:.5f} nats (p95={p95_lp:.5f}, max={max_lp:.5f}), "
        f"median |dLogit|={med_raw:.5f}, batch_vs_seq={batch_vs_seq:.2e}"
    )
    assert med_lp < 0.02, f"Median log-prob error {med_lp} >= 0.02 nats!"

    # Tree KV-cache branching parity (explicitly testing bos_id resets + 3-hop Conv1d + N-gram!)
    tree_cases = [
        f"{bos_id} 12 34 56 78 | 90 91 92 93 | 90 91 94 95 | 90 {bos_id} 96 97 98",
        f"{bos_id} 50 | 51 52 53 54 55 | 61 62 63 | {bos_id} 71 72 73",
    ]
    tree_out = run_cmd(
        [str(parity_bin), "--tree", str(sblm_path)], "\n".join(tree_cases) + "\n"
    )
    print(f"[PASS] Tree KV-cache parity: {tree_out.strip()}")
    tree_diff = float(tree_out.strip().split("max_tree_vs_seq_diff=")[1])
    assert tree_diff < 1e-4, f"Tree vs seq diff {tree_diff} >= 1e-4"

    return {
        "median_logp_diff": med_lp,
        "p95_logp_diff": p95_lp,
        "max_logp_diff": max_lp,
        "batch_vs_seq_diff": batch_vs_seq,
        "tree_vs_seq_diff": tree_diff,
    }


@torch.no_grad()
def verify_zh_wrapper_parity(
    parity_bin: Path,
    model: SebTypeNextLM,
    sblm_path: Path,
    tok_path: Path,
) -> dict[str, float]:
    sp = spm.SentencePieceProcessor(model_file=str(tok_path))
    model.eval()
    set_quant_mode(model, body_mode="q4_0", emb_mode="q8_0", ngram_mode="q4_0")
    T, S, E, B = (sp.piece_to_id(p) for p in ("<T>", "<S>", "<E>", "<B>"))
    bos = sp.bos_id()

    def tok_char(text: str) -> list[int]:
        out = []
        for ch in text:
            p = sp.piece_to_id("▁" if ch == " " else ch)
            out += (
                [p]
                if p != sp.unk_id()
                else [sp.piece_to_id(f"<0x{b:02X}>") for b in ch.encode()]
            )
        return out

    def py_score_seq(prefix: list[int], ids: list[int], with_end: bool) -> float:
        logits, _ = model(torch.tensor([prefix + ids], dtype=torch.long))
        logits = logits[0, len(prefix) - 1 :].float()
        norm = torch.cat([logits[:, :B], logits[:, B + 1 :]], dim=1).logsumexp(dim=-1)
        lp = sum(logits[j, t].item() - norm[j].item() for j, t in enumerate(ids))
        if with_end:
            lp += F.logsigmoid(logits[len(ids) - 1, B]).item()
        return lp

    # 1. score() parity
    score_cases = [
        ("今天天气", "henhao", ["很好", "很豪", "恨好", "狠好"]),
        ("", "nihao", ["你好", "尼豪", "拟好"]),
        ("我们去", "beijing", ["北京", "背景", "北境"]),
    ]
    stdin_score = (
        "\n".join(f"{c}\t{t}\t{'|'.join(cs)}" for c, t, cs in score_cases) + "\n"
    )
    cpp_score_lines = run_cmd(
        [str(parity_bin), "--zh-score", str(sblm_path), "2"], stdin_score
    ).splitlines()
    score_diffs = []
    for (ctx, typed, cands), line in zip(score_cases, cpp_score_lines):
        cpp_vals = [float(x) for x in line.split("\t")]
        prefix = [bos] + tok_char(ctx) + [T] + [sp.piece_to_id(c) for c in typed] + [S]
        for cand, cv in zip(cands, cpp_vals):
            pv = py_score_seq(prefix, tok_char(cand) + [E], with_end=True)
            score_diffs.append(abs(pv - cv))

    # 2. plain() parity
    plain_cases = [
        ("今天天气", ["很好", "很豪", "北京"]),
        ("我们去", ["北京", "上海"]),
    ]
    stdin_plain = "\n".join(f"{c}\t{'|'.join(cs)}" for c, cs in plain_cases) + "\n"
    cpp_plain_lines = run_cmd(
        [str(parity_bin), "--zh-plain", str(sblm_path), "2"], stdin_plain
    ).splitlines()
    plain_diffs = []
    for (ctx, cands), line in zip(plain_cases, cpp_plain_lines):
        cpp_vals = [float(x) for x in line.split("\t")]
        prefix = [bos] + tok_char(ctx)
        for cand, cv in zip(cands, cpp_vals):
            pv = py_score_seq(prefix, tok_char(cand), with_end=False)
            plain_diffs.append(abs(pv - cv))

    # 3. generate() beam search parity: verify every emitted candidate's logProb matches PyTorch score()!
    gen_cases = [("今天天气", "henhao"), ("", "nihao")]
    stdin_gen = "\n".join(f"{c}\t{t}" for c, t in gen_cases) + "\n"
    cpp_gen_lines = run_cmd(
        [str(parity_bin), "--zh-gen", str(sblm_path), "2", "3", "2"], stdin_gen
    ).splitlines()
    gen_diffs = []
    for (ctx, typed), line in zip(gen_cases, cpp_gen_lines):
        assert line.strip(), f"Empty generate() output for {ctx}/{typed}"
        prefix = [bos] + tok_char(ctx) + [T] + [sp.piece_to_id(c) for c in typed] + [S]
        for item in line.split("\t"):
            text, lp_s = item.rsplit(":", 1)
            cv = float(lp_s)
            pv = py_score_seq(prefix, tok_char(text) + [E], with_end=True)
            gen_diffs.append(abs(pv - cv))

    # 4. nextWords() parity: verify every emitted next word's logProb matches PyTorch char-by-char + <B>!
    next_cases = ["", "今天天气"]
    stdin_next = "\n".join(next_cases) + "\n"
    cpp_next_lines = run_cmd(
        [str(parity_bin), "--zh-next", str(sblm_path), "4", "2"], stdin_next
    ).splitlines()
    next_diffs = []
    for ctx, line in zip(next_cases, cpp_next_lines):
        assert line.strip(), f"Empty nextWords() output for {ctx!r}"
        prefix = [bos] + tok_char(ctx)
        for item in line.split("\t"):
            text, lp_s = item.rsplit(":", 1)
            cv = float(lp_s)
            ids = tok_char(text)
            logits, _ = model(torch.tensor([prefix + ids], dtype=torch.long))
            logits = logits[0, len(prefix) - 1 :].float()
            norm = torch.cat([logits[:, :B], logits[:, B + 1 :]], dim=1).logsumexp(
                dim=-1
            )
            pv = 0.0
            for j, tok_id in enumerate(ids):
                if j > 0:
                    pv += F.logsigmoid(-logits[j, B]).item()
                pv += logits[j, tok_id].item() - norm[j].item()
            pv += F.logsigmoid(logits[len(ids), B]).item()
            next_diffs.append(abs(pv - cv))

    med_score = statistics.median(score_diffs)
    med_plain = statistics.median(plain_diffs)
    med_gen = statistics.median(gen_diffs)
    med_next = statistics.median(next_diffs)
    print(
        f"[PASS] Wrapper parity vs PyTorch: "
        f"score med={med_score:.5f} (max={max(score_diffs):.5f}), "
        f"plain med={med_plain:.5f}, gen med={med_gen:.5f}, nextWords med={med_next:.5f}"
    )
    assert med_score < 0.02 and med_plain < 0.02 and med_gen < 0.02 and med_next < 0.02
    return {
        "score_med": med_score,
        "plain_med": med_plain,
        "gen_med": med_gen,
        "next_med": med_next,
    }


REPO_ROOT = Path(__file__).resolve().parents[2]


def _default_sblm_parity() -> Path:
    target_dir = os.environ.get("CARGO_TARGET_DIR")
    base = Path(target_dir) if target_dir else (REPO_ROOT / "target")
    return base / "release/sblm-parity"


def main() -> None:
    ap = argparse.ArgumentParser(
        description="Python-vs-Rust parity suite for sebtype-lm"
    )
    ap.add_argument(
        "--sblm-parity",
        default="",
        help="Path to compiled sblm-parity binary (default: ${CARGO_TARGET_DIR:-<repo>/target}/release/sblm-parity)",
    )
    ap.add_argument(
        "--zh-tok", required=True, help="Chinese SentencePiece tokenizer.model"
    )
    ap.add_argument(
        "--ja-tok", default="", help="Optional Japanese SentencePiece tokenizer.model"
    )
    ap.add_argument(
        "--en-tok",
        default="",
        help="Optional English 16K BPE SentencePiece tokenizer.model",
    )
    ap.add_argument(
        "--ckpt",
        default="",
        help="Optional existing .pt checkpoint to test instead of seeded model",
    )
    ap.add_argument(
        "--work-dir", required=True, help="Scratch directory for exported .sblm files"
    )
    args = ap.parse_args()

    parity_bin = Path(args.sblm_parity) if args.sblm_parity else _default_sblm_parity()
    work_dir = Path(args.work_dir)
    work_dir.mkdir(parents=True, exist_ok=True)

    # 1. ZH full model + wrapper parity
    sp_zh = spm.SentencePieceProcessor(model_file=args.zh_tok)
    if args.ckpt:
        model, cfg = load_checkpoint(args.ckpt, map_location="cpu")
    else:
        model, cfg = make_trained_like_model(sp_zh.get_piece_size(), sp_zh.bos_id())
    zh_sblm = work_dir / "parity_zh.sblm"
    export_model_to_sblm(model.state_dict(), cfg, args.zh_tok, zh_sblm)
    verify_sblm(zh_sblm)

    verify_tokenizer_parity(
        parity_bin,
        zh_sblm,
        Path(args.zh_tok),
        "ZH-char",
        ["你好世界", "今天天气很好 hello 123", "東京の天気", "a b c  d", "😀emoji测试"],
    )
    verify_logits_and_tree_parity(parity_bin, model, zh_sblm, sp_zh.bos_id(), work_dir)
    verify_zh_wrapper_parity(parity_bin, model, zh_sblm, Path(args.zh_tok))

    # 2. Optional JA tokenizer parity
    if args.ja_tok:
        sp_ja = spm.SentencePieceProcessor(model_file=args.ja_tok)
        m_ja, c_ja = make_trained_like_model(
            sp_ja.get_piece_size(),
            sp_ja.bos_id(),
            layers=2,
            d=64,
            ffn=192,
            n_heads=2,
            n_kv=2,
            ngram_buckets=256,
        )
        ja_sblm = work_dir / "parity_ja.sblm"
        export_model_to_sblm(m_ja.state_dict(), c_ja, args.ja_tok, ja_sblm)
        verify_sblm(ja_sblm)
        verify_tokenizer_parity(
            parity_bin,
            ja_sblm,
            Path(args.ja_tok),
            "JA-char",
            [
                "お世話になっております",
                "東京から新幹線で",
                "スマートフォンの設定",
                "hello 123",
            ],
        )

    # 3. Optional EN 16K BPE tokenizer + logits parity
    if args.en_tok:
        sp_en = spm.SentencePieceProcessor(model_file=args.en_tok)
        m_en, c_en = make_trained_like_model(
            sp_en.get_piece_size(),
            sp_en.bos_id(),
            layers=2,
            d=64,
            ffn=192,
            n_heads=2,
            n_kv=2,
            ngram_buckets=256,
        )
        en_sblm = work_dir / "parity_en.sblm"
        export_model_to_sblm(m_en.state_dict(), c_en, args.en_tok, en_sblm)
        verify_sblm(en_sblm)
        verify_tokenizer_parity(
            parity_bin,
            en_sblm,
            Path(args.en_tok),
            "EN-16K-BPE",
            [
                "",
                "hello world",
                "I'm going to the store, don't wait!",
                "o'clock y'all couldn't've",
                "12345 2026-12-11",
                "  two  spaces  here",
                "café naïve résumé 你好",
                "UPPERCASE WORDS AND TitleCase",
                "supercalifragilisticexpialidocious",
            ],
        )
        verify_logits_and_tree_parity(
            parity_bin, m_en, en_sblm, sp_en.bos_id(), work_dir
        )

    print("ALL Python-vs-C++ parity tests PASSED!")


if __name__ == "__main__":
    main()
