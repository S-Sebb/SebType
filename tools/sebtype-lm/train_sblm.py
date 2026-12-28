#!/usr/bin/env python3
"""SebType-Next Option 1A trainer for ZH, JA, and EN (#789, #790).

Uses the canonical architecture in tools/sebtype-lm/sebtype_next.py:
  - zh: 16L / d=512 / ffn=1536 / H=8 / KV=2, 1M×32 N-gram, ctx=512, char vocab + <B>
  - ja: 16L / d=512 / ffn=1536 / H=8 / KV=2, 1M×32 N-gram, ctx=512, char vocab + <B>
  - en: 16L / d=640 / ffn=1792 / H=10 / KV=2, 1M×32 N-gram, ctx=512, 16K BPE vocab

Training recipe:
  - Up to 10B tokens (524,288 tok/step: ctx=512, micro_batch=128, accum=8, BF16 + torch.compile)
  - Muon (lr=0.02, mom=0.95, wd=0.05, 5 NS steps, 0.2*sqrt(max(m, n))) for 2D hidden weights
  - AdamW (lr=3e-3, betas=(0.9, 0.95), wd=0.05/0.0) for embed / norms / convs / ngram.proj
  - AdamW (lr=3.6e-3, betas=(0.9, 0.95), wd=0.01) for ngram.table
  - Adaptive WSD: 300-step linear warmup -> constant plateau until 80% max budget or dev_loss
    saturation (patience=3 evals -> restores best plateau state) -> 1-sqrt(p) decay over final 20% to 0.05x
  - MTP-2 auxiliary loss (weight=0.3, stripped from inference checkpoints) + <B> BCE (ZH/JA)
  - Final-15% QAT (final 75% of decay): group-32 symmetric STE Q4_0 on 2D linear weights and
    ngram.table + Q8_0 STE on tied tok_emb
  - Saves inference checkpoints at 90%, 95%, 100% of total steps and produces FP32 mean avg3.pt
    plus config.json and dev_eval_summary.json, ready for tools/sebtype-lm/export_sblm.py.

Usage:
  python tools/sebtype-lm/train_sblm.py {zh,ja,en} --data-dir RUN_DIR/data --work-dir RUN_DIR/ckpt/NAME

Apache-2.0, SebType.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import queue
import re
import shutil
import threading
import time
from dataclasses import asdict, replace
from pathlib import Path
from typing import Any

import numpy as np
import sentencepiece as spm
import torch
import torch.nn.functional as F
from sebtype_next import (
    PRESET_EN,
    PRESET_JA,
    PRESET_ZH,
    Muon,
    SebTypeNextConfig,
    SebTypeNextLM,
    set_quant_mode,
)

# Per-language training recipes (Option 1A SebType-Next 0.5.0)
LANG_SPECS: dict[str, dict[str, Any]] = {
    "zh": {
        "preset": PRESET_ZH,
        "shards": ["train.0", "train.1", "train.2", "train.3", "train.4", "train.5"],
        "has_wb": True,
        "token_proportional": False,
        "seed": 259,
    },
    "ja": {
        "preset": PRESET_JA,
        "shards": ["train.0", "train.1", "train.2", "train.3", "train.4", "train.5"],
        "has_wb": True,
        "token_proportional": False,
        "seed": 565,
    },
    "en": {
        "preset": PRESET_EN,
        "shards": ["train.0.bin", "train.1.bin", "train.2.bin", "train.3.bin"],
        "has_wb": False,
        "token_proportional": True,
        "seed": 239,
    },
}


# ==============================================================================
# 1. Data loading & loss masks matching tools/{chinese,japanese,english}-lm
# ==============================================================================
def segment_starts(data: np.ndarray, bos: int, length: int) -> np.ndarray:
    step = 1 << 28
    out = np.concatenate(
        [
            np.flatnonzero(data[k : k + step] == bos) + k
            for k in range(0, len(data), step)
        ]
    )
    return out[out < len(data) - length - 1]


def between(x: torch.Tensor, start: int, stop: int) -> torch.Tensor:
    c = (x == start).cumsum(1) - (x == stop).cumsum(1)
    return c - c.min(1, keepdim=True).values > 0


def labels_cjk(
    x: torch.Tensor, t_id: int, s_id: int, bos: int
) -> tuple[torch.Tensor, torch.Tensor]:
    inside = between(x, t_id, s_id) | (x == s_id)
    y = x[:, 1:].clone()
    y[inside[:, 1:] | (y == bos)] = -100
    return x[:, :-1], y


def labels_en(
    x: torch.Tensor, t_id: int, s_id: int, bos: int
) -> tuple[torch.Tensor, torch.Tensor]:
    tc, sc = (x == t_id).cumsum(1), (x == s_id).cumsum(1)
    c = tc - sc
    depth = c - torch.minimum(c.cummin(1).values, torch.zeros_like(c))
    control = (x == t_id) | (x == s_id)
    first = control.int().argmax(1)
    starts_inside = control.any(1) & (x.gather(1, first[:, None])[:, 0] == s_id)
    inside = (
        (depth > 0) | (x == s_id) | (starts_inside[:, None] & (tc == 0) & (sc == 0))
    )
    y = x[:, 1:].clone()
    y[inside[:, 1:] | (y == bos)] = -100
    return x[:, :-1], y


def build_en_continuation_lut(sp: spm.SentencePieceProcessor) -> torch.Tensor:
    """Boolean lookup table [vocab_size] identifying EN subword continuation pieces.

    Matches engines/sebtype-lm/sebtype_lm.cpp (!mEndsWord[t]): a token is a continuation
    piece of the current word iff it is not a control/EOS piece, does not start with the
    SentencePiece word-start marker '▁', and begins with an ASCII letter or apostrophe.
    """
    n = sp.get_piece_size()
    eos_id = sp.eos_id()
    lut = torch.zeros(n, dtype=torch.bool)
    for t in range(n):
        if sp.is_control(t) or t == eos_id:
            continue
        piece = sp.id_to_piece(t)
        if not piece or piece.startswith("▁"):
            continue
        c0 = piece[0]
        if ("a" <= c0 <= "z") or ("A" <= c0 <= "Z") or c0 == "'":
            lut[t] = True
    return lut


def build_en_word_start_lut(sp: spm.SentencePieceProcessor) -> torch.Tensor:
    """Boolean LUT over vocab IDs that start an EN word ('▁' followed by an ASCII letter)."""
    n = sp.get_piece_size()
    lut = torch.zeros(n, dtype=torch.bool)
    eos_id = sp.eos_id()
    for t in range(n):
        if sp.is_control(t) or t == eos_id:
            continue
        piece = sp.id_to_piece(t)
        if len(piece) >= 2 and piece[0] == "▁":
            c1 = piece[1]
            if ("a" <= c1 <= "z") or ("A" <= c1 <= "Z"):
                lut[t] = True
    return lut


def en_correction_mask(
    inp: torch.Tensor,
    y: torch.Tensor,
    s_id: int,
    en_cont_lut: torch.Tensor | None = None,
    *,
    eos_id: int | None = None,
    en_word_start_lut: torch.Tensor | None = None,
) -> torch.Tensor:
    """Boolean mask over ALL BPE tokens belonging to an EN correction target after <S>.

    Handles both EN packing formats:
    1. Isolated long-context loader records:
         <s> clean_ctx <T> hint <S> target_word1 [target_word2] </s>
       Marks all BPE pieces of word 1 after <S>, AND when `eos_id` is provided, also marks
       all BPE pieces of an optional second target word (e.g. `<S> ▁new ▁yo rk </s>`) iff
       that second word runs directly up to `</s>`.
    2. Inline legacy replay shards:
         <s> ... <T> hint <S> target_word1 prose_word2 prose_word3 ... </s>
       Because inline records lack an explicit delimiter after the target and are followed
       by running prose (not `</s>`), only the first word's BPE pieces are marked.
    """
    valid = y != -100
    start = (inp == s_id) & valid
    if en_cont_lut is None:
        first_word = start
        cont = torch.zeros_like(valid)
    else:
        cont = en_cont_lut[y.clamp(min=0)] & valid
        group_id = ((~cont) | start).cumsum(dim=1)
        start_gid = torch.where(start, group_id, torch.zeros_like(group_id))
        active_gid = start_gid.cummax(dim=1).values
        first_word = (active_gid == group_id) & (active_gid > 0) & valid

    if eos_id is None:
        return first_word

    prev_first = F.pad(first_word[:, :-1], (1, 0), value=False)
    second_start = (~first_word) & prev_first & valid & (y != eos_id)
    if en_word_start_lut is not None:
        second_start = second_start & en_word_start_lut[y.clamp(min=0)]

    gid2 = ((~cont) | second_start).cumsum(dim=1)
    s2_gid = torch.where(second_start, gid2, torch.zeros_like(gid2))
    act2_gid = s2_gid.cummax(dim=1).values
    second_cand = (act2_gid == gid2) & (act2_gid > 0) & valid

    next_is_eos = F.pad(y[:, 1:] == eos_id, (0, 1), value=False)
    ends_before_eos = second_cand & next_is_eos
    sentinel = torch.full_like(gid2, y.size(1) + 1)
    eos_gid2 = torch.where(ends_before_eos, gid2, sentinel)
    next_eos_gid2 = eos_gid2.flip(1).cummin(dim=1).values.flip(1)
    second_word = second_cand & (next_eos_gid2 == gid2)
    return first_word | second_word


def mask_primary_isolated_eos(
    inp: torch.Tensor,
    y: torch.Tensor,
    *,
    s_id: int,
    eos_id: int,
    en_cont_lut: torch.Tensor | None,
    en_word_start_lut: torch.Tensor | None,
    n_primary: int,
) -> torch.Tensor:
    """Mask synthetic </s> immediately following <S>..target in the first n_primary rows only."""
    if n_primary <= 0:
        return y
    corr_all = en_correction_mask(
        inp[:n_primary],
        y[:n_primary],
        s_id,
        en_cont_lut,
        eos_id=eos_id,
        en_word_start_lut=en_word_start_lut,
    )
    eos_after_corr = F.pad(corr_all[:, :-1], (1, 0), value=False) & (
        y[:n_primary] == eos_id
    )
    y_out = y.clone()
    y_out[:n_primary] = y_out[:n_primary].masked_fill(eos_after_corr, -100)
    return y_out


def weighted_ce_loss(
    ce: torch.Tensor,
    inp: torch.Tensor,
    y: torch.Tensor,
    *,
    has_wb: bool,
    s_id: int,
    e_id: int,
    span_loss_weight: float = 1.0,
    en_cont_lut: torch.Tensor | None = None,
    eos_id: int | None = None,
    en_word_start_lut: torch.Tensor | None = None,
    n_primary: int | None = None,
    span_y: torch.Tensor | None = None,
) -> torch.Tensor:
    """Compute mean token CE loss with optional upweighting on conditional <S>..target tokens.

    Normalizes by total effective weight (weights.sum()) so gradient magnitude remains stable
    across values of span_loss_weight (including fractional weights < 1.0); when
    span_loss_weight == 1.0, reduces identically to unweighted mean CE over (y != -100).
    Pass `span_y` (the unmasked labels) when `y` has synthetic EOS masked to -100 so
    2-word target detection still sees the terminating EOS while keeping masked tokens at weight 0.
    """
    valid = y != -100
    if span_loss_weight == 1.0:
        return ce.sum() / valid.sum().clamp(min=1)
    sy = y if span_y is None else span_y
    if has_wb:
        span_mask = between(inp, s_id, e_id) & valid
    elif n_primary is not None and 0 <= n_primary < inp.size(0):
        # Only primary long-context rows have isolated 2-word targets directly before </s>;
        # inline replay rows must never upweight a following prose word that happens to precede </s>.
        span_mask = torch.zeros_like(valid)
        if n_primary > 0:
            span_mask[:n_primary] = en_correction_mask(
                inp[:n_primary],
                sy[:n_primary],
                s_id,
                en_cont_lut,
                eos_id=eos_id,
                en_word_start_lut=en_word_start_lut,
            )
        span_mask[n_primary:] = en_correction_mask(
            inp[n_primary:],
            sy[n_primary:],
            s_id,
            en_cont_lut,
            eos_id=None,
            en_word_start_lut=en_word_start_lut,
        )
        span_mask = span_mask & valid
    else:
        span_mask = (
            en_correction_mask(
                inp,
                sy,
                s_id,
                en_cont_lut,
                eos_id=eos_id,
                en_word_start_lut=en_word_start_lut,
            )
            & valid
        )
    weights = torch.where(
        span_mask,
        torch.full_like(ce, float(span_loss_weight)),
        valid.to(ce.dtype),
    )
    denom = weights.sum()
    denom = torch.where(denom > 0, denom, torch.ones_like(denom))
    return (ce * weights).sum() / denom


_NUMERIC_TRAIN_RE = re.compile(r"^train\.(\d+)\.bin$")


def verify_eval_replay_dir(data_dir: Path, eval_replay_dir: Path) -> None:
    """Require tokenizer.model in both --data-dir and --eval-replay-dir and verify SHA-256 match."""
    tok_src = data_dir / "tokenizer.model"
    tok_er = eval_replay_dir / "tokenizer.model"
    if not tok_src.is_file():
        raise FileNotFoundError(f"Missing tokenizer in --data-dir: {tok_src}")
    if not tok_er.is_file():
        raise FileNotFoundError(f"Missing tokenizer in --eval-replay-dir: {tok_er}")
    if (
        hashlib.sha256(tok_er.read_bytes()).hexdigest()
        != hashlib.sha256(tok_src.read_bytes()).hexdigest()
    ):
        raise ValueError(
            f"Tokenizer mismatch between --data-dir ({tok_src}) and --eval-replay-dir ({tok_er})"
        )


def _shard_sort_key(name: str) -> tuple[int, int, str]:
    m = _NUMERIC_TRAIN_RE.match(name)
    if m:
        return (0, int(m.group(1)), name)
    return (1, 0, name)


def discover_shards(
    data_dir: Path,
    default_shards: list[str],
    *,
    shards_glob: str | None = None,
) -> list[str]:
    """Discover training shards in DATA_DIR.

    When SHARDS_GLOB is set, returns all matching files sorted numerically/lexicographically.
    Otherwise discovers ALL numeric `train.<n>.bin` shards sorted numerically so extra shards
    (e.g. `train.7.bin`) are never silently ignored, falling back to DEFAULT_SHARDS if none match.
    """
    if shards_glob:
        matched = sorted(
            (p.name for p in data_dir.glob(shards_glob) if p.is_file()),
            key=_shard_sort_key,
        )
        return matched
    numeric = sorted(
        (
            p.name
            for p in data_dir.glob("train.*.bin")
            if p.is_file() and _NUMERIC_TRAIN_RE.match(p.name)
        ),
        key=_shard_sort_key,
    )
    if numeric:
        return numeric
    shards = [
        s
        for s in default_shards
        if (data_dir / (s if s.endswith(".bin") else f"{s}.bin")).exists()
    ]
    if shards:
        return shards
    return sorted(
        (p.name for p in data_dir.glob("train.*.bin") if p.is_file()),
        key=_shard_sort_key,
    )


def verify_replay_shards(
    data_dir: Path,
    primary_shards: list[str],
    replay_dir: Path,
    replay_shards: list[str],
    replay_corpus: ShardedCorpus,
    vocab_size: int,
) -> None:
    """Verify primary and replay shard sets are disjoint and replay tokens/tokenizer match."""
    primary_paths = {
        (data_dir / (s if s.endswith(".bin") else f"{s}.bin")).resolve()
        for s in primary_shards
    }
    replay_paths = {
        (replay_dir / (s if s.endswith(".bin") else f"{s}.bin")).resolve()
        for s in replay_shards
    }
    overlap = sorted(primary_paths & replay_paths)
    if overlap:
        raise ValueError(
            f"Primary and --replay-dir shard sets overlap ({len(overlap)} shared files, "
            f"e.g. {overlap[0]}). Pack continual FT shards into a separate --out-dir."
        )
    tok_p = data_dir / "tokenizer.model"
    tok_r = replay_dir / "tokenizer.model"
    if not tok_p.is_file():
        raise FileNotFoundError(
            f"Missing tokenizer.model in --data-dir ({tok_p}); required when --replay-dir is set"
        )
    if not tok_r.is_file():
        raise FileNotFoundError(
            f"Missing tokenizer.model in --replay-dir ({tok_r}); required when --replay-dir is set"
        )
    hp = hashlib.sha256(tok_p.read_bytes()).hexdigest()
    hr = hashlib.sha256(tok_r.read_bytes()).hexdigest()
    if hp != hr:
        raise ValueError(
            f"Tokenizer mismatch between --data-dir ({tok_p}) and --replay-dir ({tok_r})"
        )
    for idx, arr in enumerate(replay_corpus.bins):
        n_tok = len(arr)
        if n_tok == 0:
            continue
        # Bounded check avoids reading tens of GB from NAS on every launch/resume.
        if n_tok <= 8_000_000:
            max_id = int(arr.max())
        else:
            max_id = max(int(arr[:4_000_000].max()), int(arr[-4_000_000:].max()))
        if max_id >= vocab_size:
            raise ValueError(
                f"Replay shard {replay_shards[idx]} contains token id {max_id} >= vocab_size ({vocab_size})"
            )


def compute_adaptive_decay(
    decay_start: int,
    max_steps: int,
    *,
    effective_plateau: int,
    is_early_plateau: bool,
    qat_start_frac: float = 0.85,
) -> dict[str, Any]:
    """Compute adaptive WSD decay milestones clamped to remaining budget (never overshooting max_steps)."""
    if decay_start >= max_steps:
        decay_start = max(1, max_steps - 1)
    remaining = max(1, max_steps - decay_start)
    if is_early_plateau:
        desired = max(1200, int(0.25 * max(effective_plateau, 2000)))
        decay_steps = min(desired, remaining)
    else:
        decay_steps = remaining
    total_steps = decay_start + decay_steps
    qat_step = (
        decay_start + int(0.25 * decay_steps)
        if qat_start_frac < 1.0
        else total_steps + 1
    )
    avg_steps = sorted(
        {
            min(total_steps, decay_start + max(1, decay_steps // 2)),
            min(total_steps, decay_start + max(1, (3 * decay_steps) // 4)),
            total_steps,
        }
    )
    return {
        "decay_start": decay_start,
        "decay_steps": decay_steps,
        "total_steps": total_steps,
        "qat_step": qat_step,
        "avg_steps": avg_steps,
    }


def check_single_process() -> None:
    """Reject unsupported multi-process / DDP launches explicitly."""
    world_size = int(os.environ.get("WORLD_SIZE", "1"))
    if world_size > 1 or "LOCAL_RANK" in os.environ:
        raise RuntimeError(
            f"train_sblm.py is single-GPU only; multi-process/DDP launch detected "
            f"(WORLD_SIZE={os.environ.get('WORLD_SIZE')}, LOCAL_RANK={os.environ.get('LOCAL_RANK')})"
        )


def parse_avg_fracs(spec: str | tuple[float, ...] | list[float]) -> tuple[float, ...]:
    """Parse comma-separated checkpoint averaging fractions in (0, 1]."""
    if isinstance(spec, str):
        vals = tuple(float(tok.strip()) for tok in spec.split(",") if tok.strip())
    else:
        vals = tuple(float(v) for v in spec)
    if not vals:
        raise ValueError("avg_fracs must contain at least one fraction")
    for v in vals:
        if not (0.0 < v <= 1.0):
            raise ValueError(f"avg_fracs values must be in (0, 1], got {v}")
    return vals


def compute_schedule(
    max_steps: int,
    *,
    warmup: int = 300,
    decay_start_frac: float = 0.80,
    qat_start_frac: float = 0.85,
    avg_fracs: tuple[float, ...] = (0.90, 0.95, 1.00),
) -> dict[str, Any]:
    """Compute explicit WSD + QAT + checkpoint-averaging step milestones for MAX_STEPS."""
    if max_steps < 1:
        raise ValueError(f"max_steps must be >= 1, got {max_steps}")
    if warmup < 0:
        raise ValueError(f"warmup must be >= 0, got {warmup}")
    if warmup >= max_steps:
        raise ValueError(
            f"warmup ({warmup}) must be < max_steps ({max_steps}); reduce --warmup or increase --tokens"
        )
    if not (0.0 <= decay_start_frac <= 1.0):
        raise ValueError(f"decay_start_frac must be in [0, 1], got {decay_start_frac}")
    if not (0.0 <= qat_start_frac <= 1.0):
        raise ValueError(f"qat_start_frac must be in [0, 1], got {qat_start_frac}")
    if qat_start_frac < 1.0 and qat_start_frac < decay_start_frac:
        raise ValueError(
            f"qat_start_frac ({qat_start_frac}) must be >= decay_start_frac ({decay_start_frac})"
        )

    raw_decay = int(round(max_steps * decay_start_frac))
    if max_steps > 1:
        decay_start = min(max_steps - 1, max(warmup, raw_decay))
    else:
        decay_start = 0

    if qat_start_frac < 1.0:
        qat_step = max(
            decay_start, min(max_steps, int(round(max_steps * qat_start_frac)))
        )
    else:
        qat_step = max_steps + 1

    # Preserve requested distinct avg_fracs positions; only nudge individual collisions into nearby free slots.
    raw_avg = [
        max(1, min(max_steps, int(round(max_steps * f)))) for f in sorted(avg_fracs)
    ]
    avg_set: set[int] = set()
    for target in raw_avg:
        if target not in avg_set:
            avg_set.add(target)
        else:
            # Find nearest unused slot in [1, max_steps] (preferring stepping backward from target, then forward)
            placed = False
            for delta in range(1, max_steps + 1):
                if target - delta >= 1 and (target - delta) not in avg_set:
                    avg_set.add(target - delta)
                    placed = True
                    break
                if target + delta <= max_steps and (target + delta) not in avg_set:
                    avg_set.add(target + delta)
                    placed = True
                    break
            if not placed:
                break
    avg_steps = sorted(avg_set)

    return {
        "total_steps": max_steps,
        "warmup": warmup,
        "decay_start": decay_start,
        "qat_step": qat_step,
        "avg_steps": avg_steps,
    }


def lr_multiplier(
    step_now: int,
    *,
    warmup: int,
    decay_started: bool,
    decay_start: int,
    total_steps: int,
) -> float:
    """WSD learning-rate multiplier: linear warmup -> constant plateau -> 1-sqrt(p) decay to 0.05x."""
    if step_now < warmup:
        return (step_now + 1) / max(1, warmup)
    if not decay_started or step_now < decay_start:
        return 1.0
    p = (step_now - decay_start) / max(1, total_steps - decay_start)
    return 0.05 + 0.95 * (1.0 - math.sqrt(min(1.0, p)))


def _verify_init_config(
    ckpt_cfg: dict[str, Any], expected_cfg: SebTypeNextConfig
) -> None:
    """Verify architectural config fields in an --init-from checkpoint match EXPECTED_CFG."""
    checks: list[tuple[str, tuple[str, ...], Any]] = [
        ("vocab_size", ("vocab_size",), expected_cfg.vocab_size),
        ("d", ("d", "d_model"), expected_cfg.d),
        ("layers", ("layers", "n_layers"), expected_cfg.layers),
        ("ffn", ("ffn", "d_ff"), expected_cfg.ffn),
        ("n_heads", ("n_heads",), expected_cfg.n_heads),
        ("n_kv", ("n_kv", "n_kv_heads"), expected_cfg.n_kv),
        ("context", ("context", "max_ctx"), expected_cfg.context),
        ("conv_kernel", ("conv_kernel",), expected_cfg.conv_kernel),
        ("ngram_buckets", ("ngram_buckets",), expected_cfg.ngram_buckets),
        ("ngram_dim", ("ngram_dim",), expected_cfg.ngram_dim),
        ("rope_theta", ("rope_theta",), expected_cfg.rope_theta),
        ("rms_norm_eps", ("rms_norm_eps",), expected_cfg.rms_norm_eps),
    ]
    mismatches = []
    for label, aliases, expected in checks:
        for key in aliases:
            if key in ckpt_cfg and ckpt_cfg[key] is not None:
                got = ckpt_cfg[key]
                if isinstance(expected, float):
                    if not math.isclose(
                        float(got), expected, rel_tol=1e-5, abs_tol=1e-9
                    ):
                        mismatches.append(f"{label}: ckpt={got} != expected={expected}")
                elif int(got) != int(expected):
                    mismatches.append(f"{label}: ckpt={got} != expected={expected}")
                break
    if mismatches:
        raise ValueError(
            "Checkpoint config mismatch on --init-from: " + "; ".join(mismatches)
        )


def load_init_weights(
    model: SebTypeNextLM,
    init_from: Path | str,
    *,
    no_mtp: bool,
    expected_cfg: SebTypeNextConfig | None = None,
) -> tuple[list[str], list[str]]:
    """Load FP32 weights from an inference checkpoint (e.g. avg3.pt) with config and key verification."""
    blob = torch.load(init_from, map_location="cpu", weights_only=False)
    if (
        isinstance(blob, dict)
        and expected_cfg is not None
        and isinstance(blob.get("config"), dict)
    ):
        _verify_init_config(blob["config"], expected_cfg)
    if isinstance(blob, dict) and "state_dict" in blob:
        sd = blob["state_dict"]
    elif isinstance(blob, dict) and "model" in blob:
        sd = blob["model"]
    else:
        sd = blob
    res = model.load_state_dict(sd, strict=False)
    if res.unexpected_keys:
        raise RuntimeError(
            f"--init-from {init_from}: unexpected keys: {res.unexpected_keys}"
        )
    if no_mtp:
        if res.missing_keys:
            raise RuntimeError(
                f"--init-from {init_from} with --no-mtp: missing keys: {res.missing_keys}"
            )
    else:
        bad_missing = [k for k in res.missing_keys if not k.startswith("mtp_")]
        if bad_missing:
            raise RuntimeError(
                f"--init-from {init_from}: non-MTP missing keys: {bad_missing}"
            )
    return list(res.missing_keys), list(res.unexpected_keys)


class ShardedCorpus:
    def __init__(
        self,
        data_dir: Path,
        shard_names: list[str],
        bos_id: int,
        length: int,
        has_wb: bool,
        token_proportional: bool,
        pin_memory: bool | None = None,
    ):
        self.length = length
        self.has_wb = has_wb
        self.token_proportional = token_proportional
        self.pin_memory = (
            torch.cuda.is_available() if pin_memory is None else pin_memory
        )
        self.bins: list[np.memmap] = []
        self.wbs: list[np.memmap | None] = []
        self.starts: list[np.ndarray] = []
        self.arange_x = np.arange(length + 1, dtype=np.int64)
        self.arange_b = np.arange(length, dtype=np.int64)

        total_toks = 0
        for name in shard_names:
            bin_path = data_dir / (name if name.endswith(".bin") else f"{name}.bin")
            arr = np.memmap(bin_path, dtype=np.uint16, mode="r")
            self.bins.append(arr)
            total_toks += len(arr)
            if has_wb:
                wb_name = (
                    name.replace(".bin", ".wb")
                    if name.endswith(".bin")
                    else f"{name}.wb"
                )
                self.wbs.append(np.memmap(data_dir / wb_name, dtype=np.uint8, mode="r"))
            else:
                self.wbs.append(None)
            self.starts.append(segment_starts(arr, bos_id, length))

        self.total_tokens = total_toks
        if token_proportional:
            weights = np.array(
                [int(st[-1]) - int(st[0]) + 1 for st in self.starts], dtype=np.float64
            )
        else:
            weights = np.array([len(st) for st in self.starts], dtype=np.float64)
        self.shard_probs = weights / weights.sum()
        self.shard_cdf = np.cumsum(self.shard_probs)
        self.shard_cdf[-1] = 1.0

    def sample_batch_cpu(
        self, n: int, rng: np.random.Generator
    ) -> tuple[torch.Tensor, torch.Tensor | None]:
        u = rng.random(n)
        shard_ids = np.minimum(
            np.searchsorted(self.shard_cdf, u, side="right"), len(self.bins) - 1
        )
        x_out = np.empty((n, self.length + 1), dtype=np.int64)
        b_out = np.empty((n, self.length), dtype=np.int64) if self.has_wb else None

        for s_idx in range(len(self.bins)):
            mask = shard_ids == s_idx
            cnt = int(mask.sum())
            if cnt == 0:
                continue
            st = self.starts[s_idx]
            if self.token_proportional:
                pos = rng.integers(int(st[0]), int(st[-1]) + 1, size=cnt)
                offs = st[np.searchsorted(st, pos, side="right") - 1]
            else:
                offs = st[rng.integers(0, len(st), size=cnt)]
            x_out[mask] = self.bins[s_idx][offs[:, None] + self.arange_x]
            if self.has_wb and b_out is not None:
                wb = self.wbs[s_idx]
                assert wb is not None
                b_out[mask] = wb[offs[:, None] + self.arange_b]

        x_t = torch.from_numpy(x_out)
        b_t = torch.from_numpy(b_out) if b_out is not None else None
        if self.pin_memory:
            x_t = x_t.pin_memory()
            if b_t is not None:
                b_t = b_t.pin_memory()
        return x_t, b_t


class MixedShardedCorpus:
    """Mixes batches on-the-fly from a primary FT corpus and an existing replay corpus without duplicating shards."""

    def __init__(
        self,
        primary: ShardedCorpus,
        replay: ShardedCorpus,
        replay_ratio: float = 0.5,
        pin_memory: bool | None = None,
    ):
        if not (0.0 <= replay_ratio <= 1.0):
            raise ValueError(f"replay_ratio must be in [0, 1], got {replay_ratio}")
        if primary.length != replay.length or primary.has_wb != replay.has_wb:
            raise ValueError(
                "primary and replay corpora must have matching length and has_wb"
            )
        self.pin_memory = (
            torch.cuda.is_available() if pin_memory is None else pin_memory
        )
        # Keep sub-corpora unpinned so memory is pinned at most once after concatenation.
        primary.pin_memory = False
        replay.pin_memory = False
        self.primary = primary
        self.replay = replay
        self.replay_ratio = float(replay_ratio)
        self.length = primary.length
        self.has_wb = primary.has_wb
        self.total_tokens = primary.total_tokens + replay.total_tokens
        self.last_n_primary = 0

    def sample_batch_cpu(
        self, n: int, rng: np.random.Generator
    ) -> tuple[torch.Tensor, torch.Tensor | None]:
        if self.replay_ratio <= 0.0:
            n_primary = n
            x_cat, b_cat = self.primary.sample_batch_cpu(n, rng)
        elif self.replay_ratio >= 1.0:
            n_primary = 0
            x_cat, b_cat = self.replay.sample_batch_cpu(n, rng)
        else:
            # Stochastic rounding preserves exact expected replay_ratio even for small micro-batches.
            exact = n * self.replay_ratio
            lo = int(math.floor(exact))
            frac = exact - lo
            n_replay = lo + (1 if rng.random() < frac else 0)
            n_replay = max(0, min(n, n_replay))
            n_primary = n - n_replay
            if n_replay == 0:
                x_cat, b_cat = self.primary.sample_batch_cpu(n, rng)
            elif n_primary == 0:
                x_cat, b_cat = self.replay.sample_batch_cpu(n, rng)
            else:
                xp, bp = self.primary.sample_batch_cpu(n_primary, rng)
                xr, br = self.replay.sample_batch_cpu(n_replay, rng)
                x_cat = torch.cat([xp, xr], dim=0)
                b_cat = (
                    torch.cat([bp, br], dim=0)
                    if (bp is not None and br is not None)
                    else None
                )
        self.last_n_primary = n_primary
        if self.pin_memory:
            x_cat = x_cat.pin_memory()
            if b_cat is not None:
                b_cat = b_cat.pin_memory()
        return x_cat, b_cat


_ERROR = object()


class AsyncPrefetcher:
    """Deterministic per-micro-batch prefetcher indexed by consumed micro-batch counter for exact resume parity."""

    def __init__(
        self,
        corpus: ShardedCorpus | MixedShardedCorpus,
        micro_batch: int,
        seed: int,
        start_micro_batch: int = 0,
        maxsize: int = 8,
    ):
        self.corpus = corpus
        self.micro_batch = micro_batch
        self.seed = int(seed)
        self.batch_idx = int(start_micro_batch)
        self.q: queue.Queue = queue.Queue(maxsize=maxsize)
        self.stop_event = threading.Event()
        self.exc: BaseException | None = None
        self.thread = threading.Thread(target=self._worker, daemon=True)
        self.thread.start()

    def _worker(self) -> None:
        try:
            while not self.stop_event.is_set():
                rng = np.random.default_rng(
                    np.random.SeedSequence([self.seed, self.batch_idx])
                )
                self.batch_idx += 1
                x_t, b_t = self.corpus.sample_batch_cpu(self.micro_batch, rng)
                n_primary = (
                    self.corpus.last_n_primary
                    if isinstance(self.corpus, MixedShardedCorpus)
                    else int(x_t.size(0))
                )
                batch = (x_t, b_t, n_primary)
                while not self.stop_event.is_set():
                    try:
                        self.q.put(batch, timeout=0.5)
                        break
                    except queue.Full:
                        continue
        except BaseException as e:
            self.exc = e
            while not self.stop_event.is_set():
                try:
                    self.q.put(_ERROR, timeout=0.5)
                    break
                except queue.Full:
                    continue

    def next_cpu(self) -> tuple[torch.Tensor, torch.Tensor | None, int]:
        if self.exc is not None:
            raise self.exc
        item = self.q.get()
        if item is _ERROR or self.exc is not None:
            raise (
                self.exc
                if self.exc is not None
                else RuntimeError("AsyncPrefetcher worker failed")
            )
        return item

    def next_cuda(self) -> tuple[torch.Tensor, torch.Tensor | None, int]:
        x_t, b_t, n_primary = self.next_cpu()
        x_c = x_t.cuda(non_blocking=True)
        b_c = b_t.cuda(non_blocking=True) if b_t is not None else None
        return x_c, b_c, n_primary

    def close(self) -> None:
        self.stop_event.set()
        try:
            while not self.q.empty():
                self.q.get_nowait()
        except queue.Empty:
            pass
        self.thread.join(timeout=2.0)


# ==============================================================================
# 2. Helpers & Training Loop
# ==============================================================================
def param_summary(model: SebTypeNextLM) -> tuple[int, int, int]:
    total = sum(
        p.numel() for n, p in model.named_parameters() if not n.startswith("mtp_")
    )
    ngram_p = sum(
        p.numel() for n, p in model.named_parameters() if n.startswith("ngram.")
    )
    return total, total - ngram_p, ngram_p


def average_state_dicts(
    paths: list[Path],
) -> tuple[dict[str, Any], dict[str, torch.Tensor]]:
    blobs = [torch.load(p, map_location="cpu", weights_only=False) for p in paths]
    ref_sd = blobs[0]["state_dict"]
    avg_sd: dict[str, torch.Tensor] = {}
    for k in ref_sd:
        acc = sum(b["state_dict"][k].float() for b in blobs) / len(blobs)
        avg_sd[k] = acc.to(ref_sd[k].dtype)
    return dict(blobs[-1]["config"]), avg_sd


def train_lang(
    lang: str,
    data_dir: Path,
    work_dir: Path,
    *,
    tokens: float = 10e9,
    lr: float = 3e-3,
    muon_lr: float = 0.02,
    weight_decay: float = 0.05,
    ngram_wd: float = 0.01,
    ngram_lr_mult: float = 1.2,
    warmup: int = 300,
    decay_start_frac: float = 0.80,
    micro_batch: int = 128,
    accum: int = 8,
    qat_start_frac: float = 0.85,
    avg_fracs: tuple[float, ...] = (0.90, 0.95, 1.00),
    eval_every: int = 500,
    patience: int = 3,
    seed: int | None = None,
    resume: bool = False,
    keep_step_ckpts: bool = False,
    init_from: Path | None = None,
    no_mtp: bool = False,
    replay_dir: Path | None = None,
    replay_ratio: float = 0.5,
    shards_glob: str | None = None,
    save_every: int = 0,
    span_loss_weight: float = 1.0,
    eval_replay_dir: Path | None = None,
    mask_isolated_eos: bool = False,
) -> Path:
    check_single_process()
    if not math.isfinite(span_loss_weight) or span_loss_weight <= 0.0:
        raise ValueError(
            f"--span-loss-weight must be finite and > 0, got {span_loss_weight}"
        )
    spec = LANG_SPECS[lang]
    has_wb: bool = spec["has_wb"]
    token_proportional: bool = spec["token_proportional"]
    run_seed = spec["seed"] if seed is None else seed
    avg_fracs = parse_avg_fracs(avg_fracs)

    work_dir.mkdir(parents=True, exist_ok=True)
    tok_src = data_dir / "tokenizer.model"
    if not tok_src.is_file():
        raise FileNotFoundError(f"Missing tokenizer: {tok_src}")

    torch.manual_seed(run_seed)
    torch.cuda.manual_seed_all(run_seed)
    torch.backends.cuda.matmul.allow_tf32 = True
    torch.backends.cudnn.allow_tf32 = True

    sp = spm.SentencePieceProcessor(model_file=str(tok_src))
    bos_id = sp.bos_id()
    eos_id = sp.eos_id()
    t_id = sp.piece_to_id("<T>")
    s_id = sp.piece_to_id("<S>")
    e_id = sp.piece_to_id("<E>") if has_wb else -1
    b_id = sp.piece_to_id("<B>") if has_wb else -1

    cfg: SebTypeNextConfig = replace(
        spec["preset"],
        vocab_size=sp.get_piece_size(),
        bos_id=bos_id,
        rms_norm_eps=1e-5,
        rope_theta=10000.0,
        use_mtp=not no_mtp,
    )
    model = SebTypeNextLM(cfg).cuda()
    total_p, active_p, ngram_p = param_summary(model)
    print(
        f"[{lang}] {cfg.name}: vocab={cfg.vocab_size} bos={bos_id} infer_params={total_p / 1e6:.2f}M "
        f"active={active_p / 1e6:.2f}M ngram={ngram_p / 1e6:.2f}M has_wb={has_wb} "
        f"use_mtp={cfg.use_mtp} wd={weight_decay} ng_wd={ngram_wd}",
        flush=True,
    )

    shards = discover_shards(data_dir, spec["shards"], shards_glob=shards_glob)
    if not shards:
        raise FileNotFoundError(f"No training shards found in {data_dir}")
    print(f"[{lang}] Indexing {len(shards)} shards in {data_dir}...", flush=True)
    use_replay = replay_dir is not None
    primary_corpus = ShardedCorpus(
        data_dir,
        shards,
        bos_id,
        cfg.context,
        has_wb,
        token_proportional,
        pin_memory=False if use_replay else None,
    )
    train_corpus: ShardedCorpus | MixedShardedCorpus = primary_corpus
    if replay_dir is not None:
        replay_shards = discover_shards(replay_dir, spec["shards"])
        if not replay_shards:
            raise FileNotFoundError(f"No replay shards found in {replay_dir}")
        print(
            f"[{lang}] Indexing {len(replay_shards)} replay shards in {replay_dir} "
            f"(replay_ratio={replay_ratio:.2f})...",
            flush=True,
        )
        replay_corpus = ShardedCorpus(
            replay_dir,
            replay_shards,
            bos_id,
            cfg.context,
            has_wb,
            token_proportional,
            pin_memory=False,
        )
        verify_replay_shards(
            data_dir, shards, replay_dir, replay_shards, replay_corpus, cfg.vocab_size
        )
        train_corpus = MixedShardedCorpus(primary_corpus, replay_corpus, replay_ratio)
    dev_corpus = ShardedCorpus(
        data_dir, ["dev.0"], bos_id, cfg.context, has_wb, token_proportional
    )
    replay_dev_corpus: ShardedCorpus | None = None
    if eval_replay_dir is not None:
        verify_eval_replay_dir(data_dir, eval_replay_dir)
        replay_dev_corpus = ShardedCorpus(
            eval_replay_dir, ["dev.0"], bos_id, cfg.context, has_wb, token_proportional
        )
        print(
            f"[{lang}] Loaded --eval-replay-dir dev.0 from {eval_replay_dir} "
            f"({replay_dev_corpus.total_tokens / 1e6:.2f}M tokens)",
            flush=True,
        )

    tok_per_step = cfg.context * micro_batch * accum
    max_steps = max(1, int(tokens / tok_per_step))
    sched = compute_schedule(
        max_steps,
        warmup=warmup,
        decay_start_frac=decay_start_frac,
        qat_start_frac=qat_start_frac,
        avg_fracs=avg_fracs,
    )
    max_decay_start = sched["decay_start"]

    # When patience == 0, run the explicit fixed-budget schedule directly (clean for short 0.5B-1.0B FT runs).
    decay_started = patience == 0
    decay_start = sched["decay_start"]
    total_steps = sched["total_steps"]
    qat_step = sched["qat_step"]
    avg3_steps = list(sched["avg_steps"])

    print(
        f"[{lang}] avail_tokens={train_corpus.total_tokens / 1e9:.2f}B max_target={tokens / 1e9:.2f}B "
        f"max_steps={max_steps} warmup={warmup} decay_start={decay_start} qat_step={qat_step} "
        f"avg_steps={avg3_steps} patience={patience}",
        flush=True,
    )

    # Parameter groups: Muon for 2D hidden projections, AdamW for embed/norms/convs/ngram
    muon_params, adam_decay, adam_nodecay, ngram_params = [], [], [], []
    for n, p in model.named_parameters():
        if not p.requires_grad:
            continue
        if n.startswith("ngram.table"):
            ngram_params.append(p)
        elif (
            p.ndim >= 2
            and not n.startswith("embed.")
            and not n.startswith("ngram.")
            and ".conv." not in n
        ):
            muon_params.append(p)
        elif p.ndim >= 2:
            adam_decay.append(p)
        else:
            adam_nodecay.append(p)

    opt_muon = Muon(muon_params, lr=muon_lr, momentum=0.95, weight_decay=weight_decay)
    adam_groups: list[dict[str, Any]] = [
        {"params": adam_decay, "lr": lr, "weight_decay": weight_decay},
        {"params": adam_nodecay, "lr": lr, "weight_decay": 0.0},
    ]
    if ngram_params:
        adam_groups.append(
            {"params": ngram_params, "lr": lr * ngram_lr_mult, "weight_decay": ngram_wd}
        )
    opt_adam = torch.optim.AdamW(adam_groups, betas=(0.9, 0.95), fused=True)
    opts = [opt_muon, opt_adam]

    start_step = 0
    best_plateau_loss = float("inf")
    best_plateau_step = 0
    no_improve_evals = 0
    resume_path = work_dir / "resume.pt"
    best_plateau_path = work_dir / "best_plateau.pt"

    if resume and resume_path.is_file():
        ck = torch.load(resume_path, map_location="cuda", weights_only=False)
        model.load_state_dict(ck["model"])
        opt_muon.load_state_dict(ck["opt_muon"])
        opt_adam.load_state_dict(ck["opt_adam"])
        start_step = int(ck["step"])
        decay_started = bool(ck.get("decay_started", False))
        decay_start = int(ck.get("decay_start", max_decay_start))
        total_steps = int(ck.get("total_steps", max_steps))
        qat_step = int(ck.get("qat_step", qat_step))
        avg3_steps = list(ck.get("avg3_steps", avg3_steps))
        best_plateau_loss = float(ck.get("best_plateau_loss", float("inf")))
        best_plateau_step = int(ck.get("best_plateau_step", 0))
        no_improve_evals = int(ck.get("no_improve_evals", 0))
        print(
            f"[{lang}] Resumed at step={start_step}/{total_steps} decay_started={decay_started} "
            f"best_plateau={best_plateau_loss:.4f}@{best_plateau_step}",
            flush=True,
        )
    elif init_from is not None:
        missing, unexpected = load_init_weights(
            model, init_from, no_mtp=no_mtp, expected_cfg=cfg
        )
        print(
            f"[{lang}] Initialized weights from {init_from} "
            f"(missing={len(missing)}, unexpected={len(unexpected)}, no_mtp={no_mtp})",
            flush=True,
        )

    def lr_mult(step_now: int) -> float:
        return lr_multiplier(
            step_now,
            warmup=warmup,
            decay_started=decay_started,
            decay_start=decay_start,
            total_steps=total_steps,
        )

    b_tensor = torch.tensor([b_id], device="cuda") if has_wb else None
    en_cont_lut = build_en_continuation_lut(sp).cuda() if not has_wb else None
    en_word_start_lut = build_en_word_start_lut(sp).cuda() if not has_wb else None

    def compute_losses(
        inp: torch.Tensor, y: torch.Tensor, b: torch.Tensor | None, use_mtp: bool
    ):
        with torch.autocast("cuda", dtype=torch.bfloat16):
            logits, mtp_logits = model(inp, return_mtp=use_mtp)
        logits_f = logits.float()
        if has_wb:
            assert b_tensor is not None and b is not None
            boundary = logits_f[..., b_id]
            logits_f = logits_f.index_fill(-1, b_tensor, float("-inf"))
            ce = F.cross_entropy(
                logits_f.transpose(1, 2), y, ignore_index=-100, reduction="none"
            )
            bce = F.binary_cross_entropy_with_logits(
                boundary, b.clamp(max=1).float(), reduction="none"
            ) * (b < 2)
        else:
            ce = F.cross_entropy(
                logits_f.transpose(1, 2), y, ignore_index=-100, reduction="none"
            )
            bce = None
        mtp_ce = None
        if mtp_logits is not None:
            ml = mtp_logits.float()
            if has_wb and b_tensor is not None:
                ml = ml.index_fill(-1, b_tensor, float("-inf"))
            mtp_ce = F.cross_entropy(ml.transpose(1, 2), y[:, 1:], ignore_index=-100)
        return ce, bce, mtp_ce

    compiled_bf16 = torch.compile(compute_losses)
    compiled_qat = None

    @torch.no_grad()
    def _eval_one(
        corpus_obj: ShardedCorpus,
        body_q: str,
        emb_q: str,
        ngram_q: str | None,
    ) -> dict[str, float]:
        model.eval()
        set_quant_mode(model, body_q, emb_q, ngram_q)
        rng_dev = np.random.default_rng(0)
        total = n = aux_l = n_aux = word_l = n_word = bnd = nb = 0.0
        for _ in range(20):
            x_cpu, b_cpu = corpus_obj.sample_batch_cpu(micro_batch, rng_dev)
            x = x_cpu.cuda(non_blocking=True)
            b = b_cpu.cuda(non_blocking=True) if b_cpu is not None else None
            if has_wb:
                assert b is not None
                inp, y = labels_cjk(x, t_id, s_id, bos_id)
                loss, bl, _ = compute_losses(inp, y, b, use_mtp=False)
                in_span = between(inp, s_id, e_id) & (y != -100)
                text = (y != -100) & ~in_span
                total += loss[text].sum().item()
                n += text.sum().item()
                aux_l += loss[in_span].sum().item()
                n_aux += in_span.sum().item()
                assert bl is not None
                bnd += bl.sum().item()
                nb += (b < 2).sum().item()
            else:
                inp, y = labels_en(x, t_id, s_id, bos_id)
                loss, _, _ = compute_losses(inp, y, None, use_mtp=False)
                mask = y != -100
                total += loss[mask].sum().item()
                n += mask.sum().item()
                # Keep correction_loss backward-compatible (first piece after <S>);
                # report full target-word(s) loss separately as correction_word_loss.
                first_piece = (inp == s_id) & mask
                aux_l += loss[first_piece].sum().item()
                n_aux += first_piece.sum().item()
                whole_word = en_correction_mask(
                    inp,
                    y,
                    s_id,
                    en_cont_lut,
                    eos_id=eos_id,
                    en_word_start_lut=en_word_start_lut,
                )
                word_l += loss[whole_word].sum().item()
                n_word += whole_word.sum().item()
        model.train()
        dl = total / max(1.0, n)
        if has_wb:
            return {
                "dev_loss": dl,
                "dev_ppl": math.exp(dl),
                "span_loss": aux_l / max(1.0, n_aux),
                "boundary_loss": bnd / max(1.0, nb),
            }
        return {
            "dev_loss": dl,
            "dev_ppl": math.exp(dl),
            "correction_loss": aux_l / max(1.0, n_aux),
            "correction_word_loss": word_l / max(1.0, n_word),
        }

    @torch.no_grad()
    def evaluate(
        body_q: str = "none", emb_q: str = "none", ngram_q: str | None = None
    ) -> dict[str, float]:
        out = _eval_one(dev_corpus, body_q, emb_q, ngram_q)
        if replay_dev_corpus is not None:
            rev = _eval_one(replay_dev_corpus, body_q, emb_q, ngram_q)
            out["replay_dev_loss"] = rev["dev_loss"]
            out["replay_dev_ppl"] = rev["dev_ppl"]
            if has_wb:
                out["replay_span_loss"] = rev["span_loss"]
                out["replay_boundary_loss"] = rev["boundary_loss"]
            else:
                out["replay_correction_loss"] = rev["correction_loss"]
                out["replay_correction_word_loss"] = rev["correction_word_loss"]
        return out

    def save_infer_ckpt(path: Path) -> None:
        cfg_snap = asdict(cfg)
        cfg_snap["tokens"] = float(total_steps * tok_per_step)
        torch.save(
            {"config": cfg_snap, "state_dict": model.inference_state_dict()}, path
        )

    def save_full_state(path: Path, step_now: int) -> None:
        tmp = path.with_suffix(".pt.tmp")
        torch.save(
            {
                "step": step_now,
                "model": model.state_dict(),
                "opt_muon": opt_muon.state_dict(),
                "opt_adam": opt_adam.state_dict(),
                "decay_started": decay_started,
                "decay_start": decay_start,
                "total_steps": total_steps,
                "qat_step": qat_step,
                "avg3_steps": avg3_steps,
                "best_plateau_loss": best_plateau_loss,
                "best_plateau_step": best_plateau_step,
                "no_improve_evals": no_improve_evals,
            },
            tmp,
        )
        os.replace(tmp, path)

    log_mode = "a" if (resume and start_step > 0) else "w"
    log_f = open(work_dir / "train.log", log_mode, encoding="utf-8")
    t0 = time.time()
    qat_active = decay_started and start_step >= qat_step and qat_start_frac < 1.0
    if qat_active:
        set_quant_mode(model, "q4_0", "q8_0", "q4_0")
        compiled_qat = torch.compile(compute_losses)

    use_mask_eos = False
    if mask_isolated_eos:
        if has_wb:
            print(
                f"[{lang}] WARNING: --mask-isolated-eos is only used for English (non-word-boundary); ignoring.",
                flush=True,
            )
        else:
            use_mask_eos = True
            print(
                f"[{lang}] Enabled --mask-isolated-eos (masking synthetic </s> after <S>..target in primary corpus rows only)",
                flush=True,
            )

    prefetch = AsyncPrefetcher(
        train_corpus,
        micro_batch,
        seed=run_seed + 1000,
        start_micro_batch=start_step * accum,
    )
    saved_avg_paths: list[Path] = [
        work_dir / f"step-{stp}.pt"
        for stp in avg3_steps
        if (work_dir / f"step-{stp}.pt").is_file() and stp <= start_step
    ]

    pre_qat_report = None
    decay_trigger_reason = (
        f"fixed_schedule({decay_start_frac:.2f})"
        if patience == 0
        else f"budget_{int(round(decay_start_frac * 100))}pct"
    )
    step = start_step
    try:
        while step <= total_steps:
            if step % eval_every == 0 or step == total_steps:
                ev = (
                    evaluate("q4_0", "q8_0", "q4_0")
                    if qat_active
                    else evaluate("none", "none", "none")
                )
                if has_wb:
                    metric_str = (
                        f"dev_loss {ev['dev_loss']:.4f} ppl {ev['dev_ppl']:.2f} "
                        f"span_loss {ev['span_loss']:.4f} boundary_loss {ev['boundary_loss']:.4f}"
                    )
                    if "replay_dev_loss" in ev:
                        metric_str += (
                            f" replay_dev_loss {ev['replay_dev_loss']:.4f} "
                            f"replay_span_loss {ev['replay_span_loss']:.4f}"
                        )
                else:
                    metric_str = (
                        f"dev_loss {ev['dev_loss']:.4f} ppl {ev['dev_ppl']:.2f} "
                        f"correction_loss {ev['correction_loss']:.4f} "
                        f"correction_word_loss {ev['correction_word_loss']:.4f}"
                    )
                    if "replay_dev_loss" in ev:
                        metric_str += (
                            f" replay_dev_loss {ev['replay_dev_loss']:.4f} "
                            f"replay_correction_loss {ev['replay_correction_loss']:.4f}"
                        )
                msg = (
                    f"PROGRESS {step}/{total_steps} [{lang}] {metric_str} "
                    f"lr_mult {lr_mult(step):.3f} qat={int(qat_active)} "
                    f"elapsed {time.time() - t0:.0f}s"
                )
                print(msg, flush=True)
                log_f.write(msg + "\n")
                log_f.flush()
                if not math.isfinite(ev["dev_loss"]):
                    raise RuntimeError(f"Non-finite dev_loss at step {step}: {ev}")

                if not decay_started and step >= max(warmup, eval_every):
                    if ev["dev_loss"] < best_plateau_loss - 0.001:
                        best_plateau_loss = ev["dev_loss"]
                        best_plateau_step = step
                        no_improve_evals = 0
                        if step >= 1500:
                            save_full_state(best_plateau_path, step)
                    elif step >= 2000:
                        no_improve_evals += 1

                    should_trigger_early = patience > 0 and no_improve_evals >= patience
                    if should_trigger_early:
                        decay_started = True
                        decay_trigger_reason = f"plateau_saturated(best={best_plateau_loss:.4f}@{best_plateau_step},no_imp={no_improve_evals})"
                        if (
                            best_plateau_path.is_file()
                            and ev["dev_loss"] > best_plateau_loss + 0.003
                        ):
                            ck = torch.load(
                                best_plateau_path,
                                map_location="cuda",
                                weights_only=False,
                            )
                            model.load_state_dict(ck["model"])
                            opt_muon.load_state_dict(ck["opt_muon"])
                            opt_adam.load_state_dict(ck["opt_adam"])
                            restore_msg = (
                                f"[{lang}] Restored best_plateau state ({best_plateau_loss:.4f} @ step {best_plateau_step}) "
                                f"before starting WSD decay at step {step}"
                            )
                            print(restore_msg, flush=True)
                            log_f.write(restore_msg + "\n")
                        effective_plateau = (
                            best_plateau_step if best_plateau_step > 0 else step
                        )
                        ad = compute_adaptive_decay(
                            step,
                            max_steps,
                            effective_plateau=effective_plateau,
                            is_early_plateau=True,
                            qat_start_frac=qat_start_frac,
                        )
                        decay_start = ad["decay_start"]
                        total_steps = ad["total_steps"]
                        qat_step = ad["qat_step"]
                        avg3_steps = ad["avg_steps"]
                        trig_msg = (
                            f"[{lang}] TRIGGER WSD DECAY ({decay_trigger_reason}): "
                            f"decay_start={decay_start} qat_step={qat_step} total_steps={total_steps} "
                            f"({total_steps * tok_per_step / 1e9:.2f}B tok) avg3_steps={avg3_steps}"
                        )
                        print(trig_msg, flush=True)
                        log_f.write(trig_msg + "\n")
                        log_f.flush()

            # Trigger budget-based decay independently of eval_every cadence so short runs never miss
            # decay or overshoot --tokens.
            if not decay_started and step >= max_decay_start:
                decay_started = True
                decay_trigger_reason = f"budget_{int(round(decay_start_frac * 100))}pct"
                ad = compute_adaptive_decay(
                    step,
                    max_steps,
                    effective_plateau=step,
                    is_early_plateau=False,
                    qat_start_frac=qat_start_frac,
                )
                decay_start = ad["decay_start"]
                total_steps = ad["total_steps"]
                qat_step = ad["qat_step"]
                avg3_steps = ad["avg_steps"]
                trig_msg = (
                    f"[{lang}] TRIGGER WSD DECAY ({decay_trigger_reason}): "
                    f"decay_start={decay_start} qat_step={qat_step} total_steps={total_steps} "
                    f"({total_steps * tok_per_step / 1e9:.2f}B tok) avg3_steps={avg3_steps}"
                )
                print(trig_msg, flush=True)
                log_f.write(trig_msg + "\n")
                log_f.flush()

            if (
                decay_started
                and step == qat_step
                and qat_start_frac < 1.0
                and not qat_active
            ):
                bf = evaluate("none", "none", "none")
                ptq = evaluate("q4_0", "q8_0", "q4_0")
                pre_qat_report = {"step": step, "bf16": bf, "ptq_q4_target": ptq}
                msg = (
                    f"[{lang}] PRE-QAT step={step}: BF16 dev={bf['dev_loss']:.4f} (ppl={bf['dev_ppl']:.2f}) | "
                    f"PTQ-Q4_target dev={ptq['dev_loss']:.4f} (delta={ptq['dev_loss'] - bf['dev_loss']:+.4f})"
                )
                print(msg, flush=True)
                log_f.write(msg + "\n")
                log_f.flush()
                qat_active = True
                set_quant_mode(model, "q4_0", "q8_0", "q4_0")
                compiled_qat = torch.compile(compute_losses)

            if decay_started and step in avg3_steps:
                cp = work_dir / f"step-{step}.pt"
                save_infer_ckpt(cp)
                if cp not in saved_avg_paths:
                    saved_avg_paths.append(cp)
                print(f"[{lang}] Saved avg3 constituent checkpoint: {cp}", flush=True)

            if step == total_steps:
                break

            resume_interval = (
                save_every
                if save_every > 0
                else (2500 if total_steps >= 2500 else max(200, total_steps // 4))
            )
            if step > start_step and step % resume_interval == 0:
                save_full_state(resume_path, step)

            mult = lr_mult(step)
            for g in opt_muon.param_groups:
                g["lr"] = muon_lr * mult
            for idx_g, g in enumerate(opt_adam.param_groups):
                base = lr * ngram_lr_mult if idx_g == 2 else lr
                g["lr"] = base * mult

            if qat_active:
                set_quant_mode(model, "q4_0", "q8_0", "q4_0")
                assert compiled_qat is not None
                loss_fn = compiled_qat
            else:
                set_quant_mode(model, "none", "none", "none")
                loss_fn = compiled_bf16

            for _ in range(accum):
                x, b, n_primary = prefetch.next_cuda()
                inp, y = (
                    labels_cjk(x, t_id, s_id, bos_id)
                    if has_wb
                    else labels_en(x, t_id, s_id, bos_id)
                )
                y_raw = y
                if use_mask_eos:
                    y = mask_primary_isolated_eos(
                        inp,
                        y,
                        s_id=s_id,
                        eos_id=eos_id,
                        en_cont_lut=en_cont_lut,
                        en_word_start_lut=en_word_start_lut,
                        n_primary=n_primary,
                    )
                ce, bl, mtp_ce = loss_fn(inp, y, b, use_mtp=cfg.use_mtp)
                total_loss = weighted_ce_loss(
                    ce,
                    inp,
                    y,
                    has_wb=has_wb,
                    s_id=s_id,
                    e_id=e_id,
                    span_loss_weight=span_loss_weight,
                    en_cont_lut=en_cont_lut,
                    eos_id=eos_id,
                    en_word_start_lut=en_word_start_lut,
                    n_primary=n_primary if replay_dir is not None else None,
                    span_y=y_raw if use_mask_eos else None,
                )
                if bl is not None:
                    assert b is not None
                    total_loss = total_loss + bl.sum() / (b < 2).sum().clamp(min=1)
                if mtp_ce is not None:
                    total_loss = total_loss + 0.3 * mtp_ce
                (total_loss / accum).backward()

            grad_norm = torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
            if not torch.isfinite(grad_norm):
                raise RuntimeError(f"Non-finite grad_norm at step {step}: {grad_norm}")
            for o in opts:
                o.step()
                o.zero_grad(set_to_none=True)
            step += 1
    finally:
        prefetch.close()

    if len(saved_avg_paths) != len(avg3_steps):
        raise RuntimeError(
            f"Expected {len(avg3_steps)} avg3 checkpoints, got {saved_avg_paths}"
        )
    print(
        f"[{lang}] Averaging {len(saved_avg_paths)} checkpoints -> avg3.pt ...",
        flush=True,
    )
    avg_cfg_dict, avg_sd = average_state_dicts(saved_avg_paths)
    avg_path = work_dir / "avg3.pt"
    torch.save({"config": avg_cfg_dict, "state_dict": avg_sd}, avg_path)

    model.load_state_dict(avg_sd, strict=False)
    eval_matrix: dict[str, dict[str, float]] = {}
    for tag, bq, eq, nq in [
        ("bf16", "none", "none", "none"),
        ("q8_0", "q8_0", "q8_0", "q8_0"),
        ("q4_0_body_q8_ng_emb", "q4_0", "q8_0", "q8_0"),
        ("q4_0_target", "q4_0", "q8_0", "q4_0"),
    ]:
        ev = evaluate(bq, eq, nq)
        eval_matrix[tag] = {k: round(v, 4) for k, v in ev.items()}
        msg = f"[{lang}] AVG3 {tag:20s}: " + " ".join(
            f"{k}={v:.4f}" for k, v in ev.items()
        )
        print(msg, flush=True)
        log_f.write(msg + "\n")

    q4_delta = eval_matrix["q4_0_target"]["dev_loss"] - eval_matrix["bf16"]["dev_loss"]
    log_f.write(f"[{lang}] AVG3 Q4_0_target vs BF16 delta = {q4_delta:+.4f} nats\n")
    log_f.close()

    rich_cfg = dict(avg_cfg_dict)
    rich_cfg.update(
        {
            "lang": lang,
            "bos_id": bos_id,
            "eos_id": eos_id,
            "t_id": t_id,
            "s_id": s_id,
            "e_id": e_id,
            "b_id": b_id,
            "head_dim": cfg.d // cfg.n_heads,
            "conv_kernel": cfg.conv_kernel,
            "rms_norm_eps": cfg.rms_norm_eps,
            "rope_theta": cfg.rope_theta,
            "tie_word_embeddings": True,
            "ngram_wd": ngram_wd,
            "ngram_lr_mult": ngram_lr_mult,
            "qat_body": "q4_0",
            "qat_ngram": "q4_0",
            "qat_emb": "q8_0",
            "total_params": total_p,
            "active_params": active_p,
            "ngram_params": ngram_p,
            "steps": total_steps,
            "decay_start": decay_start,
            "decay_trigger_reason": decay_trigger_reason,
            "qat_step": qat_step,
            "avg3_steps": avg3_steps,
        }
    )
    (work_dir / "config.json").write_text(
        json.dumps(rich_cfg, indent=2) + "\n", encoding="utf-8"
    )
    shutil.copy2(tok_src, work_dir / "tokenizer.model")
    tok_vocab = data_dir / "tokenizer.vocab"
    if tok_vocab.is_file():
        shutil.copy2(tok_vocab, work_dir / "tokenizer.vocab")

    summary = {
        "lang": lang,
        "name": cfg.name,
        "total_params": total_p,
        "active_params": active_p,
        "ngram_params": ngram_p,
        "steps": total_steps,
        "tokens": float(total_steps * tok_per_step),
        "decay_start": decay_start,
        "decay_trigger_reason": decay_trigger_reason,
        "best_plateau_loss": (
            round(best_plateau_loss, 4) if math.isfinite(best_plateau_loss) else None
        ),
        "best_plateau_step": best_plateau_step
        if math.isfinite(best_plateau_loss)
        else None,
        "avg3_steps": avg3_steps,
        "span_loss_weight": span_loss_weight,
        "eval_replay_dir": str(eval_replay_dir)
        if eval_replay_dir is not None
        else None,
        "elapsed_s": round(time.time() - t0, 1),
        "pre_qat": pre_qat_report,
        "avg3_dev_evals": eval_matrix,
        "q4_0_target_minus_bf16_nats": round(q4_delta, 4),
    }
    (work_dir / "dev_eval_summary.json").write_text(
        json.dumps(summary, indent=2) + "\n", encoding="utf-8"
    )

    to_clean = [resume_path, best_plateau_path]
    if not keep_step_ckpts:
        to_clean.extend(saved_avg_paths)
    for p in to_clean:
        if p.is_file():
            p.unlink()
    return avg_path


def main() -> None:
    ap = argparse.ArgumentParser(
        description="Train SebType-Next Option 1A language models (zh, ja, en)"
    )
    ap.add_argument("lang", choices=["zh", "ja", "en"])
    ap.add_argument(
        "--data-dir",
        type=Path,
        required=True,
        help="Prepared data directory holding tokenizer.model, train.*.bin(.wb), and dev.0.bin(.wb)",
    )
    ap.add_argument(
        "--work-dir",
        type=Path,
        required=True,
        help="Output directory for checkpoints, avg3.pt, config.json, and train.log",
    )
    ap.add_argument(
        "--tokens",
        type=float,
        default=10e9,
        help="Total token budget including replay tokens (default 10B)",
    )
    ap.add_argument(
        "--lr", type=float, default=3e-3, help="AdamW peak LR (default 3e-3)"
    )
    ap.add_argument(
        "--muon-lr", type=float, default=0.02, help="Muon peak LR (default 0.02)"
    )
    ap.add_argument("--weight-decay", type=float, default=0.05)
    ap.add_argument("--ngram-wd", type=float, default=0.01)
    ap.add_argument("--ngram-lr-mult", type=float, default=1.2)
    ap.add_argument(
        "--warmup",
        type=int,
        default=300,
        help="Warmup steps (must be < total steps; default 300)",
    )
    ap.add_argument(
        "--decay-start-frac",
        type=float,
        default=0.80,
        help="Fraction of max_steps when WSD decay starts (default 0.80)",
    )
    ap.add_argument(
        "--qat-start-frac",
        type=float,
        default=0.85,
        help="Fraction of total_steps when QAT starts (default 0.85; >=1.0 disables QAT; overridden when --patience > 0 triggers adaptive decay)",
    )
    ap.add_argument(
        "--avg-fracs",
        type=str,
        default="0.90,0.95,1.00",
        help="Comma-separated fractions of total_steps to save & average into avg3.pt (overridden when --patience > 0 triggers adaptive decay)",
    )
    ap.add_argument("--eval-every", type=int, default=500)
    ap.add_argument(
        "--patience",
        type=int,
        default=3,
        help="Adaptive plateau patience in evals (0 = fixed-budget schedule honoring --decay-start-frac/--qat-start-frac/--avg-fracs)",
    )
    ap.add_argument("--micro-batch", type=int, default=128)
    ap.add_argument("--accum", type=int, default=8)
    ap.add_argument("--seed", type=int, default=None)
    ap.add_argument("--resume", action="store_true")
    ap.add_argument(
        "--save-every",
        type=int,
        default=0,
        help="Periodic resume.pt save interval in steps (0 = auto: 2500 for long runs, max(200, total_steps//4) for short runs)",
    )
    ap.add_argument(
        "--shards",
        type=str,
        default=None,
        help="Optional glob pattern for training shards in --data-dir (default: all numeric train.<n>.bin sorted numerically)",
    )
    ap.add_argument(
        "--init-from",
        type=Path,
        default=None,
        help="Initialize FP32 model weights from an existing inference checkpoint (e.g. v0.5.0 avg3.pt)",
    )
    ap.add_argument(
        "--no-mtp",
        action="store_true",
        help="Disable auxiliary MTP-2 head (recommended for short continual fine-tuning)",
    )
    ap.add_argument(
        "--replay-dir",
        type=Path,
        default=None,
        help="Directory holding existing replay train.*.bin(.wb) shards to mix into every batch (must be disjoint from --data-dir shards)",
    )
    ap.add_argument(
        "--replay-ratio",
        type=float,
        default=0.5,
        help="Fraction of each micro-batch drawn from --replay-dir (default 0.5; --tokens counts total tokens including replay)",
    )
    ap.add_argument(
        "--span-loss-weight",
        type=float,
        default=1.0,
        help="Upweight CE loss on conditional <S>..target span/correction tokens (default 1.0 = unweighted)",
    )
    ap.add_argument(
        "--eval-replay-dir",
        type=Path,
        default=None,
        help="Optional directory holding replay dev.0.bin(.wb) for dual dev evaluation during continual FT",
    )
    ap.add_argument(
        "--mask-isolated-eos",
        action="store_true",
        help="EN only: mask synthetic </s> immediately following isolated <S>..target records from CE loss",
    )
    ap.add_argument(
        "--keep-step-ckpts",
        action="store_true",
        help="Keep individual step-*.pt checkpoints alongside avg3.pt (for select.sh)",
    )
    args = ap.parse_args()

    train_lang(
        lang=args.lang,
        data_dir=args.data_dir,
        work_dir=args.work_dir,
        tokens=args.tokens,
        lr=args.lr,
        muon_lr=args.muon_lr,
        weight_decay=args.weight_decay,
        ngram_wd=args.ngram_wd,
        ngram_lr_mult=args.ngram_lr_mult,
        warmup=args.warmup,
        decay_start_frac=args.decay_start_frac,
        qat_start_frac=args.qat_start_frac,
        avg_fracs=parse_avg_fracs(args.avg_fracs),
        eval_every=args.eval_every,
        patience=args.patience,
        micro_batch=args.micro_batch,
        accum=args.accum,
        seed=args.seed,
        resume=args.resume,
        keep_step_ckpts=args.keep_step_ckpts,
        init_from=args.init_from,
        no_mtp=args.no_mtp,
        replay_dir=args.replay_dir,
        replay_ratio=args.replay_ratio,
        shards_glob=args.shards,
        save_every=args.save_every,
        span_loss_weight=args.span_loss_weight,
        eval_replay_dir=args.eval_replay_dir,
        mask_isolated_eos=args.mask_isolated_eos,
    )


if __name__ == "__main__":
    main()
