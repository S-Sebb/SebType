#!/usr/bin/env python3
"""Export a SebTypeNextLM (or pilot_train.py SebTypePilotLM) checkpoint + tokenizer to .sblm v1.

Usage:
  python export_sblm.py --ckpt model.pt --tokenizer tokenizer.model --out model.sblm
  python export_sblm.py --ckpt model.pt --tokenizer tokenizer.model --out model.sblm --verify

Binary format (.sblm v1, little-endian, 64-byte aligned, mmap-friendly, zero load-time repacking):
  - 128-byte header (magic "SBLM", version 1, flags, dims, special token IDs, section offsets)
  - 64-byte aligned Vocab section (vocab_size * 12-byte entries + UTF-8 string pool)
  - 64-byte aligned Tensor descriptor table (n_tensors * 64-byte entries)
  - 64-byte aligned Tensor data payload:
      * tok_emb        : Q8_0 (group-32 symmetric, 34 B / 32 weights)
      * 2D linear mats : Q4_0_4x8 (pre-repacked 4-row tiles, 72 B / 4x32 weights)
      * ngram.table    : Q4_0 (18 B / 32 weights, default) or Q8_0 (--ngram-quant q8_0)
      * norms/convs/proj/gate : F32 (canon conv transposed to [k, d_model] for SIMD)

Apache-2.0, SebType.
"""

from __future__ import annotations

import argparse
import json
import math
import struct
import sys
from pathlib import Path
from typing import Any

import numpy as np
import sentencepiece as spm
import torch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from sebtype_next import SebTypeNextConfig, load_checkpoint

SBLM_MAGIC = b"SBLM"
SBLM_VERSION = 1

# Header flags (must match engines/sebtype-lm/rt/sblm_format.h)
FLAG_HAS_QK_NORM = 1 << 0
FLAG_HAS_CANON_CONV = 1 << 1
FLAG_HAS_NGRAM = 1 << 2
FLAG_HAS_BOUNDARY_HEAD = 1 << 3
FLAG_TOKENIZER_BPE = 1 << 4
FLAG_ADD_DUMMY_PREFIX = 1 << 5
FLAG_LINEAR_Q4_4X8 = 1 << 6
FLAG_NGRAM_Q4 = 1 << 7

# Tensor dtypes (must match engines/sebtype-lm/rt/sblm_format.h)
DTYPE_F32 = 0
DTYPE_F16 = 1
DTYPE_Q8_0 = 2
DTYPE_Q4_0 = 3
DTYPE_Q4_0_4X8 = 4

# SentencePiece piece types (matching SentencePiece protobuf PieceType)
PIECE_NORMAL = 1
PIECE_UNKNOWN = 2
PIECE_CONTROL = 3
PIECE_USER_DEFINED = 4
PIECE_UNUSED = 5
PIECE_BYTE = 6

HEADER_FMT = "<4s10I2f3I7iI4Q"
HEADER_SIZE = struct.calcsize(HEADER_FMT)
assert HEADER_SIZE == 128

VOCAB_ENTRY_FMT = "<IHBBf"
VOCAB_ENTRY_SIZE = struct.calcsize(VOCAB_ENTRY_FMT)
assert VOCAB_ENTRY_SIZE == 12

TENSOR_DESC_FMT = "<32s4I2Q"
TENSOR_DESC_SIZE = struct.calcsize(TENSOR_DESC_FMT)
assert TENSOR_DESC_SIZE == 64


def align64(n: int) -> int:
    return (n + 63) & ~63


def quantize_q8_0(w: np.ndarray) -> bytes:
    """Quantize 2D float32 array [rows, cols] (cols % 32 == 0) into row-major BlockQ8_0 bytes."""
    assert w.ndim == 2 and (w.shape[1] % 32 == 0), f"Bad Q8_0 shape {w.shape}"
    rows, cols = w.shape
    nb = cols // 32
    wf = np.ascontiguousarray(w, dtype=np.float32).reshape(rows * nb, 32)
    max_abs = np.maximum(np.max(np.abs(wf), axis=1, keepdims=True), 1e-8)
    d_f16 = (max_abs / 127.0).astype(np.float16)
    d_eff = d_f16.astype(np.float32)
    d_eff = np.where(d_eff > 0.0, d_eff, 1e-8)
    q = np.clip(np.rint(wf / d_eff), -127.0, 127.0).astype(np.int8)

    # Structured array: 2-byte fp16 scale + 32 int8 quants = 34 bytes/block
    out = np.empty(rows * nb, dtype=[("d", "<u2"), ("qs", "i1", (32,))])
    out["d"] = d_f16.reshape(-1).view(np.uint16)
    out["qs"] = q
    return out.tobytes()


def quantize_q4_0(w: np.ndarray) -> bytes:
    """Quantize 2D float32 array [rows, cols] (cols % 32 == 0) into row-major BlockQ4_0 bytes."""
    assert w.ndim == 2 and (w.shape[1] % 32 == 0), f"Bad Q4_0 shape {w.shape}"
    rows, cols = w.shape
    nb = cols // 32
    wf = np.ascontiguousarray(w, dtype=np.float32).reshape(rows * nb, 32)
    max_abs = np.maximum(np.max(np.abs(wf), axis=1, keepdims=True), 1e-8)
    d_f16 = (max_abs / 7.5).astype(np.float16)
    d_eff = d_f16.astype(np.float32)
    d_eff = np.where(d_eff > 0.0, d_eff, 1e-8)
    q = np.clip(np.rint(wf / d_eff), -8.0, 7.0).astype(np.int8)
    u = (q + 8).astype(np.uint8)
    packed = (u[:, :16] | (u[:, 16:] << 4)).astype(np.uint8)

    # Structured array: 2-byte fp16 scale + 16 packed bytes = 18 bytes/block
    out = np.empty(rows * nb, dtype=[("d", "<u2"), ("qs", "u1", (16,))])
    out["d"] = d_f16.reshape(-1).view(np.uint16)
    out["qs"] = packed
    return out.tobytes()


def quantize_q4_0_4x8(w: np.ndarray) -> bytes:
    """Quantize 2D float32 array [rows, cols] (rows % 4 == 0, cols % 32 == 0) into BlockQ4_0_4x8.

    Layout per 4-row x 32-col tile (72 bytes, zero size overhead vs Q4_0):
      uint16_t d[4]       (8 bytes: fp16 scales for rows 0..3)
      uint8_t  qs[4][16]  (64 bytes: split-16 packed nibbles for rows 0..3)
    Tiles are ordered by (row_group = 0..rows/4-1, k_block = 0..cols/32-1).
    """
    assert w.ndim == 2 and (w.shape[0] % 4 == 0) and (w.shape[1] % 32 == 0), (
        f"Bad Q4_0_4x8 shape {w.shape} (need rows%4==0 and cols%32==0)"
    )
    rows, cols = w.shape
    ng = rows // 4
    nb = cols // 32
    wf = np.ascontiguousarray(w, dtype=np.float32).reshape(ng, 4, nb, 32)
    # Transpose to (ng, nb, 4, 32) so each (ng, nb) tile holds 4 rows x 32 cols
    wt = np.transpose(wf, (0, 2, 1, 3)).reshape(ng * nb, 4, 32)
    max_abs = np.maximum(np.max(np.abs(wt), axis=2, keepdims=True), 1e-8)
    d_f16 = (max_abs / 7.5).astype(np.float16)
    d_eff = d_f16.astype(np.float32)
    d_eff = np.where(d_eff > 0.0, d_eff, 1e-8)
    q = np.clip(np.rint(wt / d_eff), -8.0, 7.0).astype(np.int8)
    u = (q + 8).astype(np.uint8)
    packed = (u[:, :, :16] | (u[:, :, 16:] << 4)).astype(np.uint8)

    out = np.empty(ng * nb, dtype=[("d", "<u2", (4,)), ("qs", "u1", (4, 16))])
    out["d"] = d_f16.reshape(ng * nb, 4).view(np.uint16)
    out["qs"] = packed
    return out.tobytes()


def extract_tokenizer(sp: spm.SentencePieceProcessor) -> tuple[bytes, dict[str, Any]]:
    """Extract tokenizer section bytes and metadata from a SentencePieceProcessor."""
    vocab_size = sp.get_piece_size()
    entries = bytearray()
    strings = bytearray()
    special_set = {"<T>", "<S>", "<E>", "<B>"}

    multi_char_normal = 0
    for i in range(vocab_size):
        piece = sp.id_to_piece(i)
        raw = piece.encode("utf-8")
        score = float(sp.get_score(i))
        if sp.is_unknown(i):
            ptype = PIECE_UNKNOWN
        elif sp.is_control(i):
            ptype = PIECE_CONTROL
        elif sp.is_unused(i):
            ptype = PIECE_UNUSED
        elif sp.is_byte(i):
            ptype = PIECE_BYTE
        elif piece in special_set:
            ptype = PIECE_USER_DEFINED
        else:
            ptype = PIECE_NORMAL
            # Count normal pieces with >1 Unicode codepoint (excluding ▁-only) to detect BPE vs char
            stripped = piece.removeprefix("▁")
            if len(stripped) > 1 or (piece.startswith("▁") and len(piece) > 1):
                multi_char_normal += 1

        entries += struct.pack(VOCAB_ENTRY_FMT, len(strings), len(raw), ptype, 0, score)
        strings += raw

    is_bpe = multi_char_normal > 32
    enc_a = sp.encode("a", out_type=str)
    add_dummy_prefix = bool(enc_a and enc_a[0].startswith("▁"))

    def opt_id(sym: str) -> int:
        idx = sp.piece_to_id(sym)
        return -1 if idx == sp.unk_id() else int(idx)

    meta = {
        "vocab_size": vocab_size,
        "bos_id": int(sp.bos_id()),
        "eos_id": int(sp.eos_id()),
        "unk_id": int(sp.unk_id()),
        "tok_t_id": opt_id("<T>"),
        "tok_s_id": opt_id("<S>"),
        "tok_e_id": opt_id("<E>"),
        "tok_b_id": opt_id("<B>"),
        "is_bpe": is_bpe,
        "add_dummy_prefix": add_dummy_prefix,
    }
    return bytes(entries + strings), meta


def export_model_to_sblm(
    state_dict: dict[str, torch.Tensor],
    cfg: SebTypeNextConfig,
    tokenizer_path: str | Path,
    out_path: str | Path,
    ngram_quant: str = "q4_0",
) -> dict[str, Any]:
    """Serialize a SebTypeNextLM state_dict + SentencePiece tokenizer into .sblm v1."""
    sp = spm.SentencePieceProcessor(model_file=str(tokenizer_path))
    vocab_blob, tok_meta = extract_tokenizer(sp)
    if tok_meta["vocab_size"] != cfg.vocab_size:
        raise ValueError(
            f"Tokenizer vocab_size ({tok_meta['vocab_size']}) != model vocab_size ({cfg.vocab_size})"
        )

    head_dim = cfg.d // cfg.n_heads
    if cfg.d % 32 != 0 or cfg.ffn % 32 != 0 or (cfg.n_kv * head_dim) % 4 != 0:
        raise ValueError(
            f"Unsupported model dimensions: d={cfg.d}, ffn={cfg.ffn}, n_kv*head_dim={cfg.n_kv * head_dim}"
        )

    def get_f32(key: str) -> np.ndarray:
        if key not in state_dict:
            raise KeyError(f"Missing tensor {key!r} in checkpoint state_dict")
        return state_dict[key].detach().cpu().float().numpy()

    tensors: list[tuple[str, int, tuple[int, ...], bytes]] = []

    def add_f32(name: str, arr: np.ndarray) -> None:
        a = np.ascontiguousarray(arr, dtype=np.float32)
        tensors.append((name, DTYPE_F32, tuple(a.shape), a.tobytes()))

    def add_q8(name: str, arr: np.ndarray) -> None:
        tensors.append((name, DTYPE_Q8_0, tuple(arr.shape), quantize_q8_0(arr)))

    def add_q4(name: str, arr: np.ndarray) -> None:
        tensors.append((name, DTYPE_Q4_0, tuple(arr.shape), quantize_q4_0(arr)))

    def add_q4_4x8(name: str, arr: np.ndarray) -> None:
        tensors.append((name, DTYPE_Q4_0_4X8, tuple(arr.shape), quantize_q4_0_4x8(arr)))

    # 1. Tied token embeddings / lm_head (Q8_0) + final RMSNorm
    add_q8("tok_emb", get_f32("embed.weight"))
    add_f32("final_norm", get_f32("norm.weight"))

    # 2. Optional N-gram hash memory
    has_ngram = cfg.ngram_buckets > 0 and "ngram.table.weight" in state_dict
    if has_ngram:
        if ngram_quant == "q4_0":
            add_q4("ngram.table", get_f32("ngram.table.weight"))
        elif ngram_quant == "q8_0":
            add_q8("ngram.table", get_f32("ngram.table.weight"))
        else:
            raise ValueError(f"Unsupported ngram_quant: {ngram_quant}")
        add_f32("ngram.proj", get_f32("ngram.proj.weight"))
        add_f32("ngram.norm", get_f32("ngram.norm.weight"))
        gate = get_f32("ngram.gate").reshape(1)
        add_f32("ngram.gate", gate)

    # 3. Transformer layers
    for l in range(cfg.layers):
        p = f"layers.{l}"
        if cfg.use_conv:
            # PyTorch Conv1d weight: (d_model, 1, k) -> transpose to (k, d_model) for SIMD
            cw = get_f32(f"{p}.canon.conv.weight")
            assert cw.shape == (cfg.d, 1, cfg.conv_kernel), f"Bad conv shape {cw.shape}"
            add_f32(f"blk.{l}.canon", cw[:, 0, :].T)
        add_f32(f"blk.{l}.norm1", get_f32(f"{p}.norm1.weight"))
        add_q4_4x8(f"blk.{l}.wq", get_f32(f"{p}.attn.q_proj.weight"))
        add_q4_4x8(f"blk.{l}.wk", get_f32(f"{p}.attn.k_proj.weight"))
        add_q4_4x8(f"blk.{l}.wv", get_f32(f"{p}.attn.v_proj.weight"))
        add_q4_4x8(f"blk.{l}.wo", get_f32(f"{p}.attn.o_proj.weight"))
        if cfg.qk_norm:
            add_f32(f"blk.{l}.q_norm", get_f32(f"{p}.attn.q_norm.weight"))
            add_f32(f"blk.{l}.k_norm", get_f32(f"{p}.attn.k_norm.weight"))
        add_f32(f"blk.{l}.norm2", get_f32(f"{p}.norm2.weight"))
        add_q4_4x8(f"blk.{l}.w_gate", get_f32(f"{p}.mlp.gate_proj.weight"))
        add_q4_4x8(f"blk.{l}.w_up", get_f32(f"{p}.mlp.up_proj.weight"))
        add_q4_4x8(f"blk.{l}.w_down", get_f32(f"{p}.mlp.down_proj.weight"))

    # Compute 64-byte aligned layout
    vocab_offset = align64(HEADER_SIZE)
    vocab_bytes = len(vocab_blob)
    tensors_offset = align64(vocab_offset + vocab_bytes)
    tensors_table_bytes = len(tensors) * TENSOR_DESC_SIZE
    data_offset = align64(tensors_offset + tensors_table_bytes)

    cur = data_offset
    tensor_descs = bytearray()
    tensor_offsets: list[int] = []
    for name, dtype, shape, payload in tensors:
        name_b = name.encode("ascii")
        if len(name_b) >= 32:
            raise ValueError(f"Tensor name too long (>=32 bytes): {name}")
        cur = align64(cur)
        tensor_offsets.append(cur)
        n_dims = len(shape)
        d0 = shape[0]
        d1 = shape[1] if n_dims > 1 else 1
        tensor_descs += struct.pack(
            TENSOR_DESC_FMT,
            name_b.ljust(32, b"\x00"),
            dtype,
            n_dims,
            d0,
            d1,
            cur,
            len(payload),
        )
        cur += len(payload)
    total_size = align64(cur)

    flags = FLAG_LINEAR_Q4_4X8
    if cfg.qk_norm:
        flags |= FLAG_HAS_QK_NORM
    if cfg.use_conv:
        flags |= FLAG_HAS_CANON_CONV
    if has_ngram:
        flags |= FLAG_HAS_NGRAM
        if ngram_quant == "q4_0":
            flags |= FLAG_NGRAM_Q4
    if tok_meta["tok_b_id"] >= 0:
        flags |= FLAG_HAS_BOUNDARY_HEAD
    if tok_meta["is_bpe"]:
        flags |= FLAG_TOKENIZER_BPE
    if tok_meta["add_dummy_prefix"]:
        flags |= FLAG_ADD_DUMMY_PREFIX

    header = struct.pack(
        HEADER_FMT,
        SBLM_MAGIC,
        SBLM_VERSION,
        flags,
        cfg.vocab_size,
        cfg.layers,
        cfg.d,
        cfg.ffn,
        cfg.n_heads,
        cfg.n_kv,
        head_dim,
        cfg.context,
        float(cfg.rope_theta),
        float(cfg.rms_norm_eps),
        cfg.ngram_buckets if has_ngram else 0,
        cfg.ngram_dim if has_ngram else 0,
        cfg.conv_kernel if cfg.use_conv else 0,
        tok_meta["bos_id"],
        tok_meta["eos_id"],
        tok_meta["unk_id"],
        tok_meta["tok_t_id"],
        tok_meta["tok_s_id"],
        tok_meta["tok_e_id"],
        tok_meta["tok_b_id"],
        len(tensors),
        vocab_offset,
        vocab_bytes,
        tensors_offset,
        data_offset,
    )

    out_path = Path(out_path)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    with open(out_path, "wb") as f:
        f.write(header)
        f.write(b"\x00" * (vocab_offset - f.tell()))
        f.write(vocab_blob)
        f.write(b"\x00" * (tensors_offset - f.tell()))
        f.write(tensor_descs)
        for (_, _, _, payload), off in zip(tensors, tensor_offsets):
            f.write(b"\x00" * (off - f.tell()))
            f.write(payload)
        if total_size > f.tell():
            f.write(b"\x00" * (total_size - f.tell()))

    return {
        "path": str(out_path),
        "bytes": total_size,
        "n_tensors": len(tensors),
        "flags": flags,
        "vocab_size": cfg.vocab_size,
        "rms_norm_eps": float(cfg.rms_norm_eps),
        "rope_theta": float(cfg.rope_theta),
        "is_bpe": tok_meta["is_bpe"],
        "add_dummy_prefix": tok_meta["add_dummy_prefix"],
    }


def verify_sblm(path: str | Path) -> None:
    """Sanity-verify an .sblm file's header, alignment, vocab table, and tensor bounds."""
    raw = Path(path).read_bytes()
    if len(raw) < HEADER_SIZE:
        raise ValueError(f"File too small: {len(raw)}")
    fields = struct.unpack_from(HEADER_FMT, raw, 0)
    magic, version, flags = fields[0], fields[1], fields[2]
    assert magic == SBLM_MAGIC, f"Bad magic: {magic!r}"
    assert version == SBLM_VERSION, f"Bad version: {version}"
    vocab_size = fields[3]
    n_tensors = fields[23]
    vocab_offset, vocab_bytes, tensors_offset, data_offset = fields[24:28]
    for off in (vocab_offset, tensors_offset, data_offset):
        assert off % 64 == 0, f"Unaligned section offset {off}"
    assert vocab_offset + vocab_bytes <= tensors_offset
    assert tensors_offset + n_tensors * TENSOR_DESC_SIZE <= data_offset
    assert data_offset <= len(raw)

    # Check vocab entries
    str_base = vocab_offset + vocab_size * VOCAB_ENTRY_SIZE
    assert str_base <= vocab_offset + vocab_bytes
    for i in range(vocab_size):
        s_off, s_len, _, _, score = struct.unpack_from(
            VOCAB_ENTRY_FMT, raw, vocab_offset + i * VOCAB_ENTRY_SIZE
        )
        assert str_base + s_off + s_len <= vocab_offset + vocab_bytes
        assert math.isfinite(score)

    # Check tensor descriptors
    seen = set()
    for i in range(n_tensors):
        name_b, dtype, n_dims, d0, d1, off, n_bytes = struct.unpack_from(
            TENSOR_DESC_FMT, raw, tensors_offset + i * TENSOR_DESC_SIZE
        )
        name = name_b.split(b"\x00", 1)[0].decode("ascii")
        assert name not in seen, f"Duplicate tensor {name}"
        seen.add(name)
        assert off % 64 == 0, f"Unaligned tensor {name} offset {off}"
        assert off + n_bytes <= len(raw), f"Tensor {name} overflows file"
        assert dtype in (DTYPE_F32, DTYPE_F16, DTYPE_Q8_0, DTYPE_Q4_0, DTYPE_Q4_0_4X8)
        assert n_dims in (1, 2)
        assert d0 > 0 and d1 > 0
    assert "tok_emb" in seen and "final_norm" in seen


def main() -> None:
    ap = argparse.ArgumentParser(
        description="Export SebTypeNextLM checkpoint to .sblm v1"
    )
    ap.add_argument("--ckpt", required=True, help="Input .pt checkpoint path")
    ap.add_argument(
        "--tokenizer", required=True, help="SentencePiece tokenizer.model path"
    )
    ap.add_argument("--out", required=True, help="Output .sblm path")
    ap.add_argument(
        "--config",
        default="",
        help="Optional config.json (defaults to sibling config.json next to --ckpt if present)",
    )
    ap.add_argument(
        "--ngram-quant",
        choices=("q4_0", "q8_0"),
        default="q4_0",
        help="Quantization format for N-gram hash table (default: q4_0)",
    )
    ap.add_argument(
        "--verify", action="store_true", help="Verify exported file structure"
    )
    args = ap.parse_args()

    if args.config:
        cfg_json_path = Path(args.config)
        if not cfg_json_path.is_file():
            raise FileNotFoundError(f"Config file not found: {cfg_json_path}")
    else:
        cfg_json_path = Path(args.ckpt).with_name("config.json")
    model, cfg = load_checkpoint(args.ckpt, map_location="cpu")
    if cfg_json_path.is_file():
        cfg_json = json.loads(cfg_json_path.read_text(encoding="utf-8"))
        if "rms_norm_eps" in cfg_json:
            cfg.rms_norm_eps = float(cfg_json["rms_norm_eps"])
        if "rope_theta" in cfg_json:
            cfg.rope_theta = float(cfg_json["rope_theta"])
    info = export_model_to_sblm(
        model.state_dict(),
        cfg,
        args.tokenizer,
        args.out,
        ngram_quant=args.ngram_quant,
    )
    if args.verify:
        verify_sblm(args.out)
    print(
        f"Exported {info['path']} ({info['bytes'] / 1e6:.2f} MB, "
        f"{info['n_tensors']} tensors, vocab={info['vocab_size']}, "
        f"rms_norm_eps={info['rms_norm_eps']:g}, rope_theta={info['rope_theta']:g}, "
        f"bpe={info['is_bpe']}, dummy_prefix={info['add_dummy_prefix']})"
    )


if __name__ == "__main__":
    main()
