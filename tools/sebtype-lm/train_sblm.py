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
import json
import math
import os
import queue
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


class ShardedCorpus:
    def __init__(
        self,
        data_dir: Path,
        shard_names: list[str],
        bos_id: int,
        length: int,
        has_wb: bool,
        token_proportional: bool,
    ):
        self.length = length
        self.has_wb = has_wb
        self.token_proportional = token_proportional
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

        x_t = torch.from_numpy(x_out).pin_memory()
        b_t = torch.from_numpy(b_out).pin_memory() if b_out is not None else None
        return x_t, b_t


class AsyncPrefetcher:
    def __init__(
        self, corpus: ShardedCorpus, micro_batch: int, seed: int, maxsize: int = 8
    ):
        self.corpus = corpus
        self.micro_batch = micro_batch
        self.rng = np.random.default_rng(seed)
        self.q: queue.Queue = queue.Queue(maxsize=maxsize)
        self.stop_event = threading.Event()
        self.exc: BaseException | None = None
        self.thread = threading.Thread(target=self._worker, daemon=True)
        self.thread.start()

    def _worker(self) -> None:
        try:
            while not self.stop_event.is_set():
                batch = self.corpus.sample_batch_cpu(self.micro_batch, self.rng)
                while not self.stop_event.is_set():
                    try:
                        self.q.put(batch, timeout=0.5)
                        break
                    except queue.Full:
                        continue
        except BaseException as e:
            self.exc = e

    def next_cuda(self) -> tuple[torch.Tensor, torch.Tensor | None]:
        if self.exc is not None:
            raise self.exc
        x_t, b_t = self.q.get()
        x_c = x_t.cuda(non_blocking=True)
        b_c = b_t.cuda(non_blocking=True) if b_t is not None else None
        return x_c, b_c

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
    micro_batch: int = 128,
    accum: int = 8,
    qat_start_frac: float = 0.85,
    eval_every: int = 500,
    patience: int = 3,
    seed: int | None = None,
    resume: bool = False,
    keep_step_ckpts: bool = False,
) -> Path:
    spec = LANG_SPECS[lang]
    has_wb: bool = spec["has_wb"]
    token_proportional: bool = spec["token_proportional"]
    run_seed = spec["seed"] if seed is None else seed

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
        use_mtp=True,
    )
    model = SebTypeNextLM(cfg).cuda()
    total_p, active_p, ngram_p = param_summary(model)
    print(
        f"[{lang}] {cfg.name}: vocab={cfg.vocab_size} bos={bos_id} infer_params={total_p / 1e6:.2f}M "
        f"active={active_p / 1e6:.2f}M ngram={ngram_p / 1e6:.2f}M has_wb={has_wb} "
        f"wd={weight_decay} ng_wd={ngram_wd}",
        flush=True,
    )

    shards = [
        s
        for s in spec["shards"]
        if (data_dir / (s if s.endswith(".bin") else f"{s}.bin")).exists()
    ]
    if not shards:
        raise FileNotFoundError(f"No training shards found in {data_dir}")
    print(f"[{lang}] Indexing {len(shards)} shards in {data_dir}...", flush=True)
    train_corpus = ShardedCorpus(
        data_dir, shards, bos_id, cfg.context, has_wb, token_proportional
    )
    dev_corpus = ShardedCorpus(
        data_dir, ["dev.0"], bos_id, cfg.context, has_wb, token_proportional
    )

    tok_per_step = cfg.context * micro_batch * accum
    max_steps = max(1, int(tokens / tok_per_step))
    max_decay_start = int(max_steps * 0.80)

    decay_started = False
    decay_start = max_decay_start
    total_steps = max_steps
    qat_step = int(max_steps * qat_start_frac)
    avg3_steps = sorted({int(max_steps * 0.90), int(max_steps * 0.95), max_steps})
    if len(avg3_steps) < 3 and max_steps >= 3:
        avg3_steps = [max_steps - 2, max_steps - 1, max_steps]

    print(
        f"[{lang}] avail_tokens={train_corpus.total_tokens / 1e9:.2f}B max_target={tokens / 1e9:.2f}B "
        f"max_steps={max_steps} max_decay_start={max_decay_start} patience={patience}",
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

    def lr_mult(step_now: int) -> float:
        if step_now < warmup:
            return (step_now + 1) / max(1, warmup)
        if not decay_started or step_now < decay_start:
            return 1.0
        p = (step_now - decay_start) / max(1, total_steps - decay_start)
        return 0.05 + 0.95 * (1.0 - math.sqrt(min(1.0, p)))

    b_tensor = torch.tensor([b_id], device="cuda") if has_wb else None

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
    def evaluate(
        body_q: str = "none", emb_q: str = "none", ngram_q: str | None = None
    ) -> dict[str, float]:
        model.eval()
        set_quant_mode(model, body_q, emb_q, ngram_q)
        rng_dev = np.random.default_rng(0)
        total = n = aux_l = n_aux = bnd = nb = 0.0
        for _ in range(20):
            x_cpu, b_cpu = dev_corpus.sample_batch_cpu(micro_batch, rng_dev)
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
                after = (inp == s_id) & mask
                aux_l += loss[after].sum().item()
                n_aux += after.sum().item()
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
        }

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

    prefetch = AsyncPrefetcher(
        train_corpus, micro_batch, seed=run_seed + 1000 + start_step
    )
    saved_avg_paths: list[Path] = [
        work_dir / f"step-{stp}.pt"
        for stp in avg3_steps
        if (work_dir / f"step-{stp}.pt").is_file() and stp <= start_step
    ]

    pre_qat_report = None
    decay_trigger_reason = "budget_80pct"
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
                else:
                    metric_str = (
                        f"dev_loss {ev['dev_loss']:.4f} ppl {ev['dev_ppl']:.2f} "
                        f"correction_loss {ev['correction_loss']:.4f}"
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
                    should_trigger_budget = step >= max_decay_start
                    if should_trigger_early or should_trigger_budget:
                        decay_started = True
                        decay_trigger_reason = (
                            f"plateau_saturated(best={best_plateau_loss:.4f}@{best_plateau_step},no_imp={no_improve_evals})"
                            if should_trigger_early
                            else "budget_80pct"
                        )
                        if (
                            should_trigger_early
                            and best_plateau_path.is_file()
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
                        decay_start = step
                        effective_plateau = (
                            best_plateau_step
                            if should_trigger_early and best_plateau_step > 0
                            else step
                        )
                        decay_steps = max(
                            1200, int(0.25 * max(effective_plateau, 2000))
                        )
                        decay_steps = min(
                            decay_steps, max(1200, max_steps - decay_start)
                        )
                        if max_steps < 1200:
                            decay_steps = max(3, max_steps - decay_start)
                        total_steps = decay_start + decay_steps
                        qat_step = decay_start + int(0.25 * decay_steps)
                        avg3_steps = sorted(
                            {
                                decay_start + decay_steps // 2,
                                decay_start + (3 * decay_steps) // 4,
                                total_steps,
                            }
                        )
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

            if step > start_step and step % 2500 == 0:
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
                x, b = prefetch.next_cuda()
                inp, y = (
                    labels_cjk(x, t_id, s_id, bos_id)
                    if has_wb
                    else labels_en(x, t_id, s_id, bos_id)
                )
                ce, bl, mtp_ce = loss_fn(inp, y, b, use_mtp=cfg.use_mtp)
                total_loss = ce.sum() / (y != -100).sum().clamp(min=1)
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
        "best_plateau_loss": round(best_plateau_loss, 4),
        "best_plateau_step": best_plateau_step,
        "avg3_steps": avg3_steps,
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
        "--tokens", type=float, default=10e9, help="Max token budget (default 10B)"
    )
    ap.add_argument("--eval-every", type=int, default=500)
    ap.add_argument("--patience", type=int, default=3)
    ap.add_argument("--micro-batch", type=int, default=128)
    ap.add_argument("--accum", type=int, default=8)
    ap.add_argument("--seed", type=int, default=None)
    ap.add_argument("--resume", action="store_true")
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
        eval_every=args.eval_every,
        patience=args.patience,
        micro_batch=args.micro_batch,
        accum=args.accum,
        seed=args.seed,
        resume=args.resume,
        keep_step_ckpts=args.keep_step_ckpts,
    )


if __name__ == "__main__":
    main()
