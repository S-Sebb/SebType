"""Canonical SebType-Next LM architecture, Muon optimizer, and QAT Q4_0 helpers.

Matches the Option 1A winning architecture from Issue #790 / #789 Phase 4a:
  - Pre-norm RMSNorm, GQA with QK-Norm before interleaved RoPE, SwiGLU FFN
  - Tied token embedding / lm_head (Q8_0 at inference)
  - Optional Canon-A zero-init residual causal depthwise Conv1d(k=4) per block
  - Optional Multi-order (2/3/4-gram) multiplicative-XOR hash-table memory (Q4_0 at inference)
  - Optional MTP-2 auxiliary training head (stripped before export)
  - Group-32 symmetric Q4_0 / Q8_0 STE fake-quantization for QAT / PTQ evaluation
  - Muon optimizer (Newton-Schulz 5-step orthogonalized Nesterov momentum)

Apache-2.0, SebType.
"""

from __future__ import annotations

import math
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any

import torch
import torch.nn.functional as F
from torch import nn


# ==============================================================================
# 1. Group-32 symmetric Q4_0 / Q8_0 fake quantization (STE for QAT & PTQ parity)
# ==============================================================================
def fake_quant_q4_0(w: torch.Tensor, group_size: int = 32) -> torch.Tensor:
    """Group-32 symmetric 4-bit quantization matching sebtype-rt Q4_0 / Q4_0_4x8."""
    orig_shape = w.shape
    w2 = w.reshape(-1, group_size)
    max_abs = w2.abs().amax(dim=-1, keepdim=True).clamp(min=1e-8)
    scale = max_abs / 7.5
    q = torch.clamp(torch.round(w2 / scale), -8.0, 7.0)
    dq = (q * scale).reshape(orig_shape)
    return w + (dq - w).detach()


def fake_quant_q8_0(w: torch.Tensor, group_size: int = 32) -> torch.Tensor:
    """Group-32 symmetric 8-bit quantization matching sebtype-rt Q8_0."""
    orig_shape = w.shape
    w2 = w.reshape(-1, group_size)
    max_abs = w2.abs().amax(dim=-1, keepdim=True).clamp(min=1e-8)
    scale = max_abs / 127.0
    q = torch.clamp(torch.round(w2 / scale), -127.0, 127.0)
    dq = (q * scale).reshape(orig_shape)
    return w + (dq - w).detach()


class QLinear(nn.Linear):
    """Linear layer with toggleable group-32 Q4_0 / Q8_0 fake-quantization."""

    def __init__(self, in_features: int, out_features: int, bias: bool = False):
        super().__init__(in_features, out_features, bias=bias)
        self.quant_mode: str = "none"  # "none", "q4_0", "q8_0"

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        w = self.weight
        if self.quant_mode == "q4_0" and (w.shape[-1] % 32 == 0):
            w = fake_quant_q4_0(w, 32)
        elif self.quant_mode == "q8_0" and (w.shape[-1] % 32 == 0):
            w = fake_quant_q8_0(w, 32)
        return F.linear(x, w, self.bias)


def set_quant_mode(
    model: nn.Module,
    body_mode: str,
    emb_mode: str = "none",
    ngram_mode: str | None = None,
) -> None:
    """Toggle fake-quantization modes across QLinear, embedding, and N-gram table."""
    for m in model.modules():
        if isinstance(m, QLinear):
            m.quant_mode = body_mode
    if hasattr(model, "emb_quant_mode"):
        model.emb_quant_mode = emb_mode
    if getattr(model, "ngram", None) is not None and ngram_mode is not None:
        model.ngram.quant_mode = ngram_mode


# ==============================================================================
# 2. Core Building Blocks (bit-for-bit match to pilot_train.py & sebtype-rt)
# ==============================================================================
class RMSNorm(nn.Module):
    def __init__(self, dim: int, eps: float = 1e-6):
        super().__init__()
        self.eps = eps
        self.weight = nn.Parameter(torch.ones(dim))

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return F.rms_norm(x, (x.shape[-1],), self.weight, self.eps)


def build_rope(
    max_seq: int,
    head_dim: int,
    theta: float = 10000.0,
    device: str | torch.device = "cpu",
) -> tuple[torch.Tensor, torch.Tensor]:
    inv_freq = 1.0 / (
        theta ** (torch.arange(0, head_dim, 2, device=device).float() / head_dim)
    )
    t = torch.arange(max_seq, device=device).float()
    freqs = torch.outer(t, inv_freq)
    return torch.cos(freqs), torch.sin(freqs)


def apply_rope(x: torch.Tensor, cos: torch.Tensor, sin: torch.Tensor) -> torch.Tensor:
    """Interleaved rotary position embeddings matching pilot_train.py / sebtype-rt."""
    # x: (B, H, T, D)
    T = x.shape[2]
    c = cos[:T].unsqueeze(0).unsqueeze(0).to(x.dtype)
    s = sin[:T].unsqueeze(0).unsqueeze(0).to(x.dtype)
    x1 = x[..., ::2]
    x2 = x[..., 1::2]
    out = torch.stack((x1 * c - x2 * s, x1 * s + x2 * c), dim=-1)
    return out.flatten(-2)


class CausalDepthwiseConv1d(nn.Module):
    """Canon-A zero-init residual causal depthwise Conv1d(k=4).

    O(1) per token via 3-hop parent[cell] lookup in sebtype-rt's KV-tree arena.
    """

    def __init__(self, dim: int, kernel_size: int = 4):
        super().__init__()
        self.k = kernel_size
        self.conv = nn.Conv1d(
            dim,
            dim,
            kernel_size,
            padding=kernel_size - 1,
            groups=dim,
            bias=False,
        )
        nn.init.zeros_(self.conv.weight)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        # x: (B, T, D)
        y = self.conv(x.transpose(1, 2))[..., : x.shape[1]].transpose(1, 2)
        return x + y


class NgramHashEmbedding(nn.Module):
    """Multi-order (2-gram, 3-gram, 4-gram) multiplicative-XOR hash-table memory.

    Never crosses bos_id boundaries. Uses exact uint64-compatible primes and masks
    matching sebtype-rt's C++ hash lookup bit-for-bit.
    """

    P1 = 1000003
    P2 = 1000033
    P3 = 1000037
    P4 = 1000039

    def __init__(
        self,
        num_buckets: int,
        ngram_dim: int,
        d_model: int,
        bos_id: int = 1,
        rms_norm_eps: float = 1e-5,
    ):
        super().__init__()
        if num_buckets <= 0 or (num_buckets & (num_buckets - 1)) != 0:
            raise ValueError(f"num_buckets must be a power of 2, got {num_buckets}")
        if ngram_dim <= 0 or (ngram_dim % 32) != 0:
            raise ValueError(f"ngram_dim must be a multiple of 32, got {ngram_dim}")
        self.num_buckets = num_buckets
        self.mask = num_buckets - 1
        self.ngram_dim = ngram_dim
        self.bos_id = bos_id
        self.table = nn.Embedding(num_buckets, ngram_dim)
        nn.init.normal_(self.table.weight, mean=0.0, std=0.02)
        self.proj = nn.Linear(3 * ngram_dim, d_model, bias=False)
        self.norm = RMSNorm(d_model, eps=rms_norm_eps)
        self.gate = nn.Parameter(torch.tensor(0.2))
        self.quant_mode: str = "none"

    def _hash_indices(self, x: torch.Tensor):
        # x: (B, T) int64. Never cross bos_id boundaries. Works for any T >= 1.
        _, T = x.shape
        xp = F.pad(x, (3, 0), value=self.bos_id)
        x0 = xp[:, 3 : 3 + T]
        x1 = xp[:, 2 : 2 + T]
        x2 = xp[:, 1 : 1 + T]
        x3 = xp[:, 0:T]

        m2 = (x0 != self.bos_id) & (x1 != self.bos_id)
        m3 = m2 & (x2 != self.bos_id)
        m4 = m3 & (x3 != self.bos_id)

        p1, p2, p3, p4 = self.P1, self.P2, self.P3, self.P4
        h2 = ((x1 * p1) ^ (x0 * p2) ^ 0x11111) & self.mask
        h3 = ((x2 * p1) ^ (x1 * p2) ^ (x0 * p3) ^ 0x22222) & self.mask
        h4 = ((x3 * p1) ^ (x2 * p2) ^ (x1 * p3) ^ (x0 * p4) ^ 0x33333) & self.mask
        return h2, h3, h4, m2, m3, m4

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        h2, h3, h4, m2, m3, m4 = self._hash_indices(x)
        w = self.table.weight
        if self.quant_mode == "q8_0":
            w = fake_quant_q8_0(w, 32)
        elif self.quant_mode == "q4_0":
            w = fake_quant_q4_0(w, 32)
        e2 = F.embedding(h2, w) * m2.unsqueeze(-1).to(w.dtype)
        e3 = F.embedding(h3, w) * m3.unsqueeze(-1).to(w.dtype)
        e4 = F.embedding(h4, w) * m4.unsqueeze(-1).to(w.dtype)
        cat = torch.cat([e2, e3, e4], dim=-1)
        return self.gate * self.norm(self.proj(cat))


class GQAAttention(nn.Module):
    def __init__(
        self,
        d: int,
        n_heads: int,
        n_kv: int,
        qk_norm: bool = True,
        rms_norm_eps: float = 1e-5,
    ):
        super().__init__()
        if d % n_heads != 0:
            raise ValueError(f"d ({d}) must be divisible by n_heads ({n_heads})")
        if n_heads % n_kv != 0:
            raise ValueError(f"n_heads ({n_heads}) must be divisible by n_kv ({n_kv})")
        self.n_heads = n_heads
        self.n_kv = n_kv
        self.head_dim = d // n_heads
        self.qk_norm = qk_norm
        self.q_proj = QLinear(d, n_heads * self.head_dim, bias=False)
        self.k_proj = QLinear(d, n_kv * self.head_dim, bias=False)
        self.v_proj = QLinear(d, n_kv * self.head_dim, bias=False)
        self.o_proj = QLinear(n_heads * self.head_dim, d, bias=False)
        if qk_norm:
            self.q_norm = RMSNorm(self.head_dim, eps=rms_norm_eps)
            self.k_norm = RMSNorm(self.head_dim, eps=rms_norm_eps)

    def forward(
        self, x: torch.Tensor, cos: torch.Tensor, sin: torch.Tensor
    ) -> torch.Tensor:
        B, T, D = x.shape
        q = self.q_proj(x).view(B, T, self.n_heads, self.head_dim)
        k = self.k_proj(x).view(B, T, self.n_kv, self.head_dim)
        v = self.v_proj(x).view(B, T, self.n_kv, self.head_dim)
        if self.qk_norm:
            q = self.q_norm(q)
            k = self.k_norm(k)
        q = apply_rope(q.transpose(1, 2), cos, sin)
        k = apply_rope(k.transpose(1, 2), cos, sin)
        v = v.transpose(1, 2)
        if self.n_kv != self.n_heads:
            rep = self.n_heads // self.n_kv
            k = k.repeat_interleave(rep, dim=1)
            v = v.repeat_interleave(rep, dim=1)
        y = F.scaled_dot_product_attention(q, k, v, is_causal=True)
        return self.o_proj(y.transpose(1, 2).contiguous().view(B, T, D))


class SwiGLU(nn.Module):
    def __init__(self, d: int, ffn: int):
        super().__init__()
        self.gate_proj = QLinear(d, ffn, bias=False)
        self.up_proj = QLinear(d, ffn, bias=False)
        self.down_proj = QLinear(ffn, d, bias=False)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return self.down_proj(F.silu(self.gate_proj(x)) * self.up_proj(x))


class Block(nn.Module):
    def __init__(self, cfg: SebTypeNextConfig):
        super().__init__()
        self.norm1 = RMSNorm(cfg.d, eps=cfg.rms_norm_eps)
        self.use_conv = cfg.use_conv
        if self.use_conv:
            self.canon = CausalDepthwiseConv1d(cfg.d, kernel_size=cfg.conv_kernel)
        self.attn = GQAAttention(
            cfg.d,
            cfg.n_heads,
            cfg.n_kv,
            qk_norm=cfg.qk_norm,
            rms_norm_eps=cfg.rms_norm_eps,
        )
        self.norm2 = RMSNorm(cfg.d, eps=cfg.rms_norm_eps)
        self.mlp = SwiGLU(cfg.d, cfg.ffn)

    def forward(
        self, x: torch.Tensor, cos: torch.Tensor, sin: torch.Tensor
    ) -> torch.Tensor:
        if self.use_conv:
            x = self.canon(x)
        x = x + self.attn(self.norm1(x), cos, sin)
        return x + self.mlp(self.norm2(x))


# ==============================================================================
# 3. Model Config & SebTypeNextLM
# ==============================================================================
@dataclass
class SebTypeNextConfig:
    vocab_size: int = 6081
    context: int = 512
    layers: int = 16
    d: int = 512
    ffn: int = 1536
    n_heads: int = 8
    n_kv: int = 2
    qk_norm: bool = True
    use_conv: bool = True
    conv_kernel: int = 4
    ngram_buckets: int = 1048576
    ngram_dim: int = 32
    bos_id: int = 1
    rope_theta: float = 10000.0
    rms_norm_eps: float = 1e-5
    use_mtp: bool = False
    name: str = "sebtype-next"

    @classmethod
    def from_dict(
        cls, d: dict[str, Any], *, is_pilot_ckpt: bool = False
    ) -> SebTypeNextConfig:
        """Build config from a SebTypeNextConfig or pilot_train.py PilotConfig dict."""
        kwargs: dict[str, Any] = {}
        aliases = {
            "n_layers": "layers",
            "d_model": "d",
            "ffn_dim": "ffn",
            "n_kv_heads": "n_kv",
            "max_ctx": "context",
        }
        valid = {f.name for f in cls.__dataclass_fields__.values()}
        for k, v in d.items():
            k2 = aliases.get(k, k)
            if k2 in valid:
                kwargs[k2] = v
        # pilot_train.py used RMSNorm default eps=1e-5 without storing rms_norm_eps in config.
        if is_pilot_ckpt and "rms_norm_eps" not in kwargs:
            kwargs["rms_norm_eps"] = 1e-5
        return cls(**kwargs)

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


# Option 1A presets (SebType-Next 0.5.0, #790)
PRESET_ZH = SebTypeNextConfig(
    name="sebtype-next-zh",
    vocab_size=6587,
    context=512,
    layers=16,
    d=512,
    ffn=1536,
    n_heads=8,
    n_kv=2,
    qk_norm=True,
    use_conv=True,
    conv_kernel=4,
    ngram_buckets=1048576,
    ngram_dim=32,
    rope_theta=10000.0,
    rms_norm_eps=1e-5,
    use_mtp=True,
)

PRESET_JA = SebTypeNextConfig(
    name="sebtype-next-ja",
    vocab_size=5500,
    context=512,
    layers=16,
    d=512,
    ffn=1536,
    n_heads=8,
    n_kv=2,
    qk_norm=True,
    use_conv=True,
    conv_kernel=4,
    ngram_buckets=1048576,
    ngram_dim=32,
    rope_theta=10000.0,
    rms_norm_eps=1e-5,
    use_mtp=True,
)

PRESET_EN = SebTypeNextConfig(
    name="sebtype-next-en",
    vocab_size=16384,
    context=512,
    layers=16,
    d=640,
    ffn=1792,
    n_heads=10,
    n_kv=2,
    qk_norm=True,
    use_conv=True,
    conv_kernel=4,
    ngram_buckets=1048576,
    ngram_dim=32,
    rope_theta=10000.0,
    rms_norm_eps=1e-5,
    use_mtp=True,
)


class SebTypeNextLM(nn.Module):
    def __init__(self, cfg: SebTypeNextConfig):
        super().__init__()
        self.cfg = cfg
        self.embed = nn.Embedding(cfg.vocab_size, cfg.d)
        nn.init.normal_(self.embed.weight, mean=0.0, std=0.02)
        self.emb_quant_mode: str = "none"
        self.ngram = (
            NgramHashEmbedding(
                cfg.ngram_buckets,
                cfg.ngram_dim,
                cfg.d,
                bos_id=cfg.bos_id,
                rms_norm_eps=cfg.rms_norm_eps,
            )
            if cfg.ngram_buckets > 0
            else None
        )
        self.layers = nn.ModuleList([Block(cfg) for _ in range(cfg.layers)])
        self.norm = RMSNorm(cfg.d, eps=cfg.rms_norm_eps)

        # Optional MTP-2 auxiliary head (training only, discarded before export)
        if cfg.use_mtp:
            self.mtp_norm_h = RMSNorm(cfg.d, eps=cfg.rms_norm_eps)
            self.mtp_norm_e = RMSNorm(cfg.d, eps=cfg.rms_norm_eps)
            self.mtp_proj = nn.Linear(2 * cfg.d, cfg.d, bias=False)
            self.mtp_block = SwiGLU(cfg.d, cfg.ffn)
            self.mtp_out_norm = RMSNorm(cfg.d, eps=cfg.rms_norm_eps)
        else:
            self.mtp_proj = None

        cos, sin = build_rope(
            cfg.context, cfg.d // cfg.n_heads, cfg.rope_theta, device="cpu"
        )
        self.register_buffer("rope_cos", cos, persistent=False)
        self.register_buffer("rope_sin", sin, persistent=False)

        # Standard residual depth scaling
        for m in self.modules():
            if isinstance(m, (nn.Linear, QLinear)):
                nn.init.normal_(m.weight, mean=0.0, std=0.02)
                if m.bias is not None:
                    nn.init.zeros_(m.bias)
        scale = 1.0 / math.sqrt(2.0 * cfg.layers)
        for blk in self.layers:
            blk.attn.o_proj.weight.data.mul_(scale)
            blk.mlp.down_proj.weight.data.mul_(scale)

    def _emb_weight(self) -> torch.Tensor:
        w = self.embed.weight
        if self.emb_quant_mode == "q8_0" and (w.shape[-1] % 32 == 0):
            return fake_quant_q8_0(w, 32)
        if self.emb_quant_mode == "q4_0" and (w.shape[-1] % 32 == 0):
            return fake_quant_q4_0(w, 32)
        return w

    def forward(
        self, inp: torch.Tensor, return_mtp: bool = False
    ) -> tuple[torch.Tensor, torch.Tensor | None]:
        ew = self._emb_weight()
        x = F.embedding(inp, ew)
        if self.ngram is not None:
            x = x + self.ngram(inp)

        for blk in self.layers:
            x = blk(x, self.rope_cos, self.rope_sin)

        h = self.norm(x)
        logits = F.linear(h, ew)

        mtp_logits = None
        if return_mtp and self.mtp_proj is not None:
            h_prev = self.mtp_norm_h(h[:, :-1])
            e_next = self.mtp_norm_e(F.embedding(inp[:, 1:], ew))
            m = self.mtp_proj(torch.cat([h_prev, e_next], dim=-1))
            m = m + self.mtp_block(m)
            mtp_logits = F.linear(self.mtp_out_norm(m), ew)

        return logits, mtp_logits

    def inference_state_dict(self) -> dict[str, torch.Tensor]:
        """Return CPU state dict with training-only MTP weights stripped."""
        return {
            k: v.detach().cpu()
            for k, v in self.state_dict().items()
            if not k.startswith("mtp_")
        }


def load_checkpoint(
    path: str | Path, map_location: str = "cpu"
) -> tuple[SebTypeNextLM, SebTypeNextConfig]:
    """Load a SebTypeNextLM checkpoint (.pt file or directory containing avg3.pt)."""
    import json

    p = Path(path)
    if p.is_dir():
        cand = p / "avg3.pt"
        if not cand.is_file():
            pts = sorted(p.glob("*.pt"))
            if not pts:
                raise FileNotFoundError(f"No .pt checkpoint found in {p}")
            cand = pts[-1]
        p = cand
    ckpt = torch.load(p, map_location=map_location, weights_only=False)
    cfg_dict = dict(ckpt["config"])
    sib_cfg = p.parent / "config.json"
    if sib_cfg.is_file():
        disk_cfg = json.loads(sib_cfg.read_text(encoding="utf-8"))
        for k in ("rms_norm_eps", "rope_theta", "bos_id"):
            if k in disk_cfg and k not in cfg_dict:
                cfg_dict[k] = disk_cfg[k]
    sd = ckpt["state_dict"]
    is_pilot = "qat_start_frac" in cfg_dict and "rms_norm_eps" not in cfg_dict
    cfg = SebTypeNextConfig.from_dict(cfg_dict, is_pilot_ckpt=is_pilot)
    cfg.use_mtp = False
    clean_sd = {k: v for k, v in sd.items() if not k.startswith("mtp_")}
    model = SebTypeNextLM(cfg)
    model.load_state_dict(clean_sd, strict=True)
    return model, cfg


# ==============================================================================
# 4. Muon Optimizer (Newton-Schulz orthogonalized momentum for 2D matrices)
# ==============================================================================
@torch.no_grad()
def zeropower_via_newtonschulz5(G: torch.Tensor, steps: int = 5) -> torch.Tensor:
    assert G.ndim >= 2
    a, b, c = (3.4445, -4.7750, 2.0315)
    X = G.bfloat16()
    if G.size(-2) > G.size(-1):
        X = X.mT
    X = X / (X.norm(dim=(-2, -1), keepdim=True) + 1e-7)
    for _ in range(steps):
        A = X @ X.mT
        B = b * A + c * (A @ A)
        X = a * X + B @ X
    if G.size(-2) > G.size(-1):
        X = X.mT
    return X


class Muon(torch.optim.Optimizer):
    """Muon optimizer with Moonlight RMS scaling (0.2 * sqrt(max(A, B))) + decoupled WD."""

    def __init__(
        self,
        params,
        lr: float = 0.02,
        momentum: float = 0.95,
        weight_decay: float = 0.01,
        ns_steps: int = 5,
    ):
        defaults = dict(
            lr=lr, momentum=momentum, weight_decay=weight_decay, ns_steps=ns_steps
        )
        super().__init__(params, defaults)

    @torch.no_grad()
    def step(self):
        for group in self.param_groups:
            lr = group["lr"]
            mom = group["momentum"]
            wd = group["weight_decay"]
            ns = group["ns_steps"]
            for p in group["params"]:
                if p.grad is None:
                    continue
                g = p.grad
                state = self.state[p]
                if "buf" not in state:
                    state["buf"] = torch.zeros_like(g)
                buf = state["buf"]
                buf.lerp_(g, 1 - mom)
                u = g.lerp(buf, mom)  # Nesterov
                u = zeropower_via_newtonschulz5(u, steps=ns)
                scale = 0.2 * math.sqrt(max(u.shape[-2], u.shape[-1]))
                if wd != 0:
                    p.mul_(1 - lr * wd)
                p.add_(u.to(p.dtype), alpha=-lr * scale)
