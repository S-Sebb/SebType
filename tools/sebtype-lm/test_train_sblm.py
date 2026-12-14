"""Unit tests for tools/sebtype-lm/train_sblm.py continual FT support and --long-context packing (Part of #815)."""

from __future__ import annotations

import sys
import tempfile
from pathlib import Path

import numpy as np
import torch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/sebtype-lm"))

import sebtype_next
import train_sblm


def _tiny_cfg(*, use_mtp: bool) -> sebtype_next.SebTypeNextConfig:
    return sebtype_next.SebTypeNextConfig(
        name="tiny-test",
        vocab_size=64,
        context=32,
        layers=2,
        d=32,
        ffn=64,
        n_heads=4,
        n_kv=2,
        conv_kernel=4,
        ngram_buckets=64,
        ngram_dim=32,
        bos_id=1,
        use_mtp=use_mtp,
    )


def test_init_from_and_no_mtp() -> None:
    torch.manual_seed(0)
    src_model = sebtype_next.SebTypeNextLM(_tiny_cfg(use_mtp=True))
    infer_sd = src_model.inference_state_dict()
    assert not any(k.startswith("mtp_") for k in infer_sd)

    with tempfile.TemporaryDirectory() as td:
        ckpt_path = Path(td) / "avg3.pt"
        torch.save({"config": {"name": "tiny-test"}, "state_dict": infer_sd}, ckpt_path)

        # 1. --no-mtp: missing_keys == [] and unexpected_keys == []
        m_no_mtp = sebtype_next.SebTypeNextLM(_tiny_cfg(use_mtp=False))
        assert not any(n.startswith("mtp_") for n, _ in m_no_mtp.named_parameters())
        missing, unexpected = train_sblm.load_init_weights(
            m_no_mtp, ckpt_path, no_mtp=True
        )
        assert missing == [], f"expected no missing keys, got {missing}"
        assert unexpected == [], f"expected no unexpected keys, got {unexpected}"
        for k, v in infer_sd.items():
            assert torch.equal(m_no_mtp.state_dict()[k], v)

        x = torch.randint(0, 64, (2, 16))
        logits, mtp_logits = m_no_mtp(x, return_mtp=False)
        assert logits.shape == (2, 16, 64)
        assert mtp_logits is None

        # 2. With MTP enabled: missing_keys must contain ONLY mtp_* keys, unexpected_keys == []
        m_mtp = sebtype_next.SebTypeNextLM(_tiny_cfg(use_mtp=True))
        missing2, unexpected2 = train_sblm.load_init_weights(
            m_mtp, ckpt_path, no_mtp=False
        )
        assert unexpected2 == []
        assert missing2 and all(k.startswith("mtp_") for k in missing2)

        # 3. Unexpected key in checkpoint must raise RuntimeError
        bad_unexp = dict(infer_sd)
        bad_unexp["bogus.weight"] = torch.zeros(1)
        bad_path = Path(td) / "bad_unexp.pt"
        torch.save({"state_dict": bad_unexp}, bad_path)
        try:
            train_sblm.load_init_weights(m_no_mtp, bad_path, no_mtp=True)
            raise AssertionError("expected RuntimeError for unexpected key")
        except RuntimeError as e:
            assert "unexpected keys" in str(e)

        # 4. Missing non-MTP key must raise RuntimeError
        bad_miss = {k: v for k, v in infer_sd.items() if k != "norm.weight"}
        bad_miss_path = Path(td) / "bad_miss.pt"
        torch.save({"state_dict": bad_miss}, bad_miss_path)
        try:
            train_sblm.load_init_weights(m_mtp, bad_miss_path, no_mtp=False)
            raise AssertionError("expected RuntimeError for missing non-MTP key")
        except RuntimeError as e:
            assert "non-MTP missing keys" in str(e)


def _write_synthetic_shard(
    directory: Path,
    name: str,
    bos_id: int,
    tok_lo: int,
    tok_hi: int,
    *,
    has_wb: bool,
    wb_fill: int,
    n_segments: int = 30,
    seg_len: int = 40,
) -> None:
    toks = []
    wbs = []
    for s in range(n_segments):
        toks.append(bos_id)
        wbs.append(2)
        for j in range(seg_len - 1):
            toks.append(tok_lo + ((s * 17 + j) % (tok_hi - tok_lo)))
            wbs.append(wb_fill)
    np.array(toks, dtype=np.uint16).tofile(directory / f"{name}.bin")
    if has_wb:
        np.array(wbs, dtype=np.uint8).tofile(directory / f"{name}.wb")


def test_replay_dir_batch_mixing() -> None:
    bos_id = 1
    ctx = 16
    with tempfile.TemporaryDirectory() as td:
        pdir = Path(td) / "ft"
        rdir = Path(td) / "replay"
        pdir.mkdir()
        rdir.mkdir()

        # CJK-style with .wb
        _write_synthetic_shard(
            pdir, "train.0", bos_id, 100, 150, has_wb=True, wb_fill=0
        )
        _write_synthetic_shard(
            rdir, "train.0", bos_id, 200, 250, has_wb=True, wb_fill=1
        )

        primary = train_sblm.ShardedCorpus(
            pdir,
            ["train.0"],
            bos_id,
            ctx,
            has_wb=True,
            token_proportional=False,
            pin_memory=False,
        )
        replay = train_sblm.ShardedCorpus(
            rdir,
            ["train.0"],
            bos_id,
            ctx,
            has_wb=True,
            token_proportional=False,
            pin_memory=False,
        )
        mixed = train_sblm.MixedShardedCorpus(primary, replay, replay_ratio=0.5)
        rng = np.random.default_rng(42)
        x, b = mixed.sample_batch_cpu(16, rng)
        assert x.shape == (16, ctx + 1)
        assert b is not None and b.shape == (16, ctx)
        # First 8 rows from primary (tokens in 100..149, wb==0 after BOS), last 8 from replay (200..249, wb==1)
        assert (x[:8, 1] >= 100).all() and (x[:8, 1] < 150).all()
        assert (x[8:, 1] >= 200).all() and (x[8:, 1] < 250).all()
        assert (b[:8, 1] == 0).all()
        assert (b[8:, 1] == 1).all()

        # Replay ratio 0.25 -> 4 of 16 rows from replay
        mixed25 = train_sblm.MixedShardedCorpus(primary, replay, replay_ratio=0.25)
        x25, _ = mixed25.sample_batch_cpu(16, rng)
        assert (x25[:12, 1] < 150).all()
        assert (x25[12:, 1] >= 200).all()

        # EN-style without .wb (token_proportional=True)
        pdir_en = Path(td) / "ft_en"
        rdir_en = Path(td) / "replay_en"
        pdir_en.mkdir()
        rdir_en.mkdir()
        _write_synthetic_shard(
            pdir_en, "train.0", bos_id, 300, 350, has_wb=False, wb_fill=0
        )
        _write_synthetic_shard(
            rdir_en, "train.0", bos_id, 400, 450, has_wb=False, wb_fill=0
        )
        p_en = train_sblm.ShardedCorpus(
            pdir_en,
            ["train.0.bin"],
            bos_id,
            ctx,
            has_wb=False,
            token_proportional=True,
            pin_memory=False,
        )
        r_en = train_sblm.ShardedCorpus(
            rdir_en,
            ["train.0.bin"],
            bos_id,
            ctx,
            has_wb=False,
            token_proportional=True,
            pin_memory=False,
        )
        m_en = train_sblm.MixedShardedCorpus(p_en, r_en, replay_ratio=0.5)
        xe, be = m_en.sample_batch_cpu(10, rng)
        assert be is None
        assert (xe[:5, 1] >= 300).all() and (xe[:5, 1] < 350).all()
        assert (xe[5:, 1] >= 400).all() and (xe[5:, 1] < 450).all()


def test_short_run_wsd_qat_schedule() -> None:
    # 0.5B tokens @ 524,288 tok/step = 953 steps
    s_half = train_sblm.compute_schedule(
        954,
        warmup=50,
        decay_start_frac=0.50,
        qat_start_frac=0.70,
        avg_fracs=train_sblm.parse_avg_fracs("0.90,0.95,1.00"),
    )
    assert s_half["total_steps"] == 954
    assert s_half["decay_start"] == 477
    assert s_half["qat_step"] == 668
    assert s_half["avg_steps"] == [859, 906, 954]

    # 1.0B tokens @ 524,288 tok/step = 1,907 steps
    s_one = train_sblm.compute_schedule(
        1907,
        warmup=100,
        decay_start_frac=0.50,
        qat_start_frac=0.70,
        avg_fracs=(0.90, 0.95, 1.00),
    )
    assert s_one["total_steps"] == 1907
    assert s_one["decay_start"] == 954
    assert s_one["qat_step"] == 1335
    assert s_one["avg_steps"] == [1716, 1812, 1907]

    # Verify LR curve: warmup -> plateau -> 1 - sqrt(p) -> 0.05 at total_steps
    kw = dict(
        warmup=50,
        decay_started=True,
        decay_start=s_half["decay_start"],
        total_steps=s_half["total_steps"],
    )
    assert abs(train_sblm.lr_multiplier(0, **kw) - 1 / 50) < 1e-6
    assert abs(train_sblm.lr_multiplier(49, **kw) - 1.0) < 1e-6
    assert abs(train_sblm.lr_multiplier(200, **kw) - 1.0) < 1e-6
    assert abs(train_sblm.lr_multiplier(477, **kw) - 1.0) < 1e-6
    mid = train_sblm.lr_multiplier(715, **kw)
    assert 0.25 < mid < 0.45, mid
    assert abs(train_sblm.lr_multiplier(954, **kw) - 0.05) < 1e-6

    # QAT disabled when qat_start_frac >= 1.0
    s_no_qat = train_sblm.compute_schedule(954, warmup=50, qat_start_frac=1.0)
    assert s_no_qat["qat_step"] > 954


def test_long_context_packing_helpers() -> None:
    # ZH join_turns_cjk & pack_long_chunks
    sys.path.insert(0, str(ROOT / "tools/chinese-lm"))
    import pack as zh_pack

    joined_zh = zh_pack.join_turns_cjk(["今天天气不错", "我们去公园吧！", "好的没问题"])
    assert joined_zh == "今天天气不错。我们去公园吧！好的没问题", joined_zh
    chunks_zh = zh_pack.pack_long_chunks(
        ["今天去超市买了苹果和香蕉"] * 25, min_chars=200, max_chars=400
    )
    assert chunks_zh and all(200 <= len(c) <= 400 for c in chunks_zh)

    # EN join_turns_en & pack_long_chunks_en & LONG_CONTEXT_CHARS
    sys.path.insert(0, str(ROOT / "tools/english-lm"))
    if "pack" in sys.modules:
        del sys.modules["pack"]
    import pack as en_pack

    joined_en = en_pack.join_turns_en(["Hello there", "How are you?", "Doing great"])
    assert joined_en == "Hello there. How are you? Doing great", joined_en
    long_text = " ".join(["testing"] * 180)  # ~1440 chars
    assert len(en_pack.segments(long_text)) >= 4  # default 300-char segments
    assert (
        len(en_pack.segments(long_text, context_chars=en_pack.LONG_CONTEXT_CHARS)) == 1
    )


if __name__ == "__main__":
    test_init_from_and_no_mtp()
    print("PASS test_init_from_and_no_mtp")
    test_replay_dir_batch_mixing()
    print("PASS test_replay_dir_batch_mixing")
    test_short_run_wsd_qat_schedule()
    print("PASS test_short_run_wsd_qat_schedule")
    test_long_context_packing_helpers()
    print("PASS test_long_context_packing_helpers")
