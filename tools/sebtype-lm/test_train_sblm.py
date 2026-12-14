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

        # 5. Architectural config mismatch must raise ValueError
        bad_cfg_path = Path(td) / "bad_cfg.pt"
        torch.save(
            {
                "config": {"vocab_size": 64, "d": 128, "layers": 2},
                "state_dict": infer_sd,
            },
            bad_cfg_path,
        )
        try:
            train_sblm.load_init_weights(
                m_no_mtp,
                bad_cfg_path,
                no_mtp=True,
                expected_cfg=_tiny_cfg(use_mtp=False),
            )
            raise AssertionError("expected ValueError for config mismatch")
        except ValueError as e:
            assert "config mismatch" in str(e)


def test_discover_and_verify_replay_shards() -> None:
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        pdir = root / "primary"
        rdir = root / "replay"
        pdir.mkdir()
        rdir.mkdir()
        # Non-contiguous numeric shard indices must ALL be discovered in numeric order
        for idx in (0, 2, 7, 10):
            _write_synthetic_shard(
                pdir,
                f"train.{idx}",
                1,
                5,
                30,
                has_wb=False,
                wb_fill=0,
                n_segments=4,
                seg_len=24,
            )
        found = train_sblm.discover_shards(pdir, ["train.0.bin"])
        assert found == ["train.0.bin", "train.2.bin", "train.7.bin", "train.10.bin"], (
            found
        )

        # Explicit --shards GLOB
        found_glob = train_sblm.discover_shards(
            pdir, ["train.0.bin"], shards_glob="train.[02].bin"
        )
        assert found_glob == ["train.0.bin", "train.2.bin"], found_glob

        p_corpus = train_sblm.ShardedCorpus(
            pdir, found, 1, 16, has_wb=False, token_proportional=True, pin_memory=False
        )
        # Overlapping / identical primary and replay dirs must fail loudly
        try:
            train_sblm.verify_replay_shards(
                pdir, found, pdir, found, p_corpus, vocab_size=64
            )
            raise AssertionError("expected ValueError for overlapping shard dirs")
        except ValueError as e:
            assert "overlap" in str(e)

        # Missing tokenizer.model in either dir must fail loudly when --replay-dir is set
        _write_synthetic_shard(
            rdir,
            "train.0",
            1,
            10,
            30,
            has_wb=False,
            wb_fill=0,
            n_segments=4,
            seg_len=24,
        )
        r_ok = train_sblm.ShardedCorpus(
            rdir,
            ["train.0.bin"],
            1,
            16,
            has_wb=False,
            token_proportional=True,
            pin_memory=False,
        )
        try:
            train_sblm.verify_replay_shards(
                pdir, found, rdir, ["train.0.bin"], r_ok, vocab_size=64
            )
            raise AssertionError(
                "expected FileNotFoundError when data_dir tokenizer missing"
            )
        except FileNotFoundError as e:
            assert "tokenizer.model" in str(e)

        (pdir / "tokenizer.model").write_bytes(b"tok-A")
        try:
            train_sblm.verify_replay_shards(
                pdir, found, rdir, ["train.0.bin"], r_ok, vocab_size=64
            )
            raise AssertionError(
                "expected FileNotFoundError when replay_dir tokenizer missing"
            )
        except FileNotFoundError as e:
            assert "tokenizer.model" in str(e)

        # Tokenizer mismatch between primary and replay dirs must fail loudly
        (rdir / "tokenizer.model").write_bytes(b"tok-B")
        try:
            train_sblm.verify_replay_shards(
                pdir, found, rdir, ["train.0.bin"], r_ok, vocab_size=64
            )
            raise AssertionError("expected ValueError for tokenizer mismatch")
        except ValueError as e:
            assert "tokenizer" in str(e)

        # Replay token ID >= vocab_size must fail loudly (with matching tokenizers)
        (rdir / "tokenizer.model").write_bytes(b"tok-A")
        _write_synthetic_shard(
            rdir,
            "train.bad",
            1,
            70,
            99,
            has_wb=False,
            wb_fill=0,
            n_segments=4,
            seg_len=24,
        )
        r_bad = train_sblm.ShardedCorpus(
            rdir,
            ["train.bad.bin"],
            1,
            16,
            has_wb=False,
            token_proportional=True,
            pin_memory=False,
        )
        try:
            train_sblm.verify_replay_shards(
                pdir, found, rdir, ["train.bad.bin"], r_bad, vocab_size=64
            )
            raise AssertionError("expected ValueError for out-of-range replay token")
        except ValueError as e:
            assert "vocab_size" in str(e)

        # Matching tokenizer and valid token IDs pass
        train_sblm.verify_replay_shards(
            pdir, found, rdir, ["train.0.bin"], r_ok, vocab_size=64
        )

        # Bounded head/tail scan on >8M-token shard catches out-of-range tail without scanning whole file
        class _FakeLargeCorpus:
            def __init__(self, arr: np.ndarray):
                self.bins = [arr]

        large = np.ones(8_000_010, dtype=np.uint16)
        train_sblm.verify_replay_shards(
            pdir, found, rdir, ["train.0.bin"], _FakeLargeCorpus(large), vocab_size=64
        )
        large[-5] = 99
        try:
            train_sblm.verify_replay_shards(
                pdir,
                found,
                rdir,
                ["train.0.bin"],
                _FakeLargeCorpus(large),
                vocab_size=64,
            )
            raise AssertionError(
                "expected ValueError for out-of-range tail token in large shard"
            )
        except ValueError as e:
            assert "vocab_size" in str(e)


def test_stochastic_rounding_and_prefetch_determinism() -> None:
    bos_id = 1
    ctx = 16
    with tempfile.TemporaryDirectory() as td:
        pdir = Path(td) / "ft"
        rdir = Path(td) / "replay"
        pdir.mkdir()
        rdir.mkdir()
        _write_synthetic_shard(pdir, "train.0", bos_id, 10, 30, has_wb=False, wb_fill=0)
        _write_synthetic_shard(rdir, "train.0", bos_id, 40, 60, has_wb=False, wb_fill=0)
        primary = train_sblm.ShardedCorpus(
            pdir,
            ["train.0.bin"],
            bos_id,
            ctx,
            has_wb=False,
            token_proportional=True,
            pin_memory=True,
        )
        replay = train_sblm.ShardedCorpus(
            rdir,
            ["train.0.bin"],
            bos_id,
            ctx,
            has_wb=False,
            token_proportional=True,
            pin_memory=True,
        )
        mixed = train_sblm.MixedShardedCorpus(
            primary, replay, replay_ratio=0.25, pin_memory=False
        )
        # Sub-corpora must not pin memory individually
        assert primary.pin_memory is False and replay.pin_memory is False
        rng = np.random.default_rng(123)
        replay_rows = 0
        draws = 400
        for _ in range(draws):
            x, _ = mixed.sample_batch_cpu(2, rng)
            replay_rows += int((x[:, 1] >= 40).sum())
        frac = replay_rows / (draws * 2)
        assert 0.18 <= frac <= 0.32, f"expected ~0.25 replay fraction, got {frac:.3f}"

        # Deterministic resume parity by micro-batch index
        pf_full = train_sblm.AsyncPrefetcher(mixed, 4, seed=99, start_micro_batch=0)
        batches = [pf_full.next_cpu()[0] for _ in range(5)]
        pf_full.close()
        pf_resume = train_sblm.AsyncPrefetcher(mixed, 4, seed=99, start_micro_batch=3)
        b3 = pf_resume.next_cpu()[0]
        b4 = pf_resume.next_cpu()[0]
        pf_resume.close()
        assert torch.equal(batches[3], b3)
        assert torch.equal(batches[4], b4)


def test_schedule_validation_and_single_process() -> None:
    import os

    # warmup >= max_steps must raise
    try:
        train_sblm.compute_schedule(50, warmup=50)
        raise AssertionError("expected ValueError for warmup >= max_steps")
    except ValueError as e:
        assert "warmup" in str(e)

    # qat_start_frac < decay_start_frac must raise
    try:
        train_sblm.compute_schedule(
            1000, warmup=50, decay_start_frac=0.60, qat_start_frac=0.50
        )
        raise AssertionError(
            "expected ValueError for qat_start_frac < decay_start_frac"
        )
    except ValueError as e:
        assert "qat_start_frac" in str(e)

    # Single collision in avg_fracs preserves distinct non-colliding entries
    s_col = train_sblm.compute_schedule(
        10, warmup=2, decay_start_frac=0.5, avg_fracs=(0.50, 0.99, 1.00)
    )
    assert len(s_col["avg_steps"]) == 3
    assert len(set(s_col["avg_steps"])) == 3
    assert 5 in s_col["avg_steps"] and 10 in s_col["avg_steps"], s_col["avg_steps"]

    # Adaptive decay clamping on short runs (never overshoots max_steps or skips avg checkpoints)
    ad_400 = train_sblm.compute_adaptive_decay(
        320, 400, effective_plateau=320, is_early_plateau=False, qat_start_frac=0.85
    )
    assert ad_400["total_steps"] == 400, ad_400
    assert ad_400["decay_steps"] == 80, ad_400
    assert 320 < ad_400["qat_step"] < 400, ad_400
    assert len(ad_400["avg_steps"]) == 3 and ad_400["avg_steps"][-1] == 400, ad_400
    assert all(320 < s <= 400 for s in ad_400["avg_steps"]), ad_400

    ad_1907 = train_sblm.compute_adaptive_decay(
        1526, 1907, effective_plateau=1526, is_early_plateau=False, qat_start_frac=0.85
    )
    assert ad_1907["total_steps"] == 1907, ad_1907
    assert ad_1907["decay_steps"] == 381, ad_1907
    assert len(ad_1907["avg_steps"]) == 3 and ad_1907["avg_steps"][-1] == 1907

    # Early plateau on long run preserves 25% decay (min 1200), while clamping if close to max_steps
    ad_long = train_sblm.compute_adaptive_decay(
        8000, 15000, effective_plateau=6000, is_early_plateau=True, qat_start_frac=0.85
    )
    assert ad_long["decay_steps"] == 1500 and ad_long["total_steps"] == 9500, ad_long
    ad_near_end = train_sblm.compute_adaptive_decay(
        1500, 1907, effective_plateau=1400, is_early_plateau=True, qat_start_frac=0.85
    )
    assert ad_near_end["total_steps"] == 1907 and ad_near_end["decay_steps"] == 407, (
        ad_near_end
    )

    # DDP / multi-process guard
    old_ws = os.environ.get("WORLD_SIZE")
    old_lr = os.environ.get("LOCAL_RANK")
    try:
        os.environ["WORLD_SIZE"] = "2"
        os.environ.pop("LOCAL_RANK", None)
        try:
            train_sblm.check_single_process()
            raise AssertionError("expected RuntimeError for WORLD_SIZE=2")
        except RuntimeError as e:
            assert "multi-process" in str(e)
        os.environ.pop("WORLD_SIZE", None)
        os.environ["LOCAL_RANK"] = "0"
        try:
            train_sblm.check_single_process()
            raise AssertionError("expected RuntimeError for LOCAL_RANK")
        except RuntimeError as e:
            assert "multi-process" in str(e)
    finally:
        if old_ws is None:
            os.environ.pop("WORLD_SIZE", None)
        else:
            os.environ["WORLD_SIZE"] = old_ws
        if old_lr is None:
            os.environ.pop("LOCAL_RANK", None)
        else:
            os.environ["LOCAL_RANK"] = old_lr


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
    long_text = " ".join(["testing"] * 120)  # ~960 chars
    assert len(en_pack.segments(long_text)) >= 3  # default 300-char segments
    assert (
        len(en_pack.segments(long_text, context_chars=en_pack.LONG_CONTEXT_CHARS)) == 1
    )

    # Output directory, overwrite safety & tokenizer.model copy/verification in --long-context mode
    with tempfile.TemporaryDirectory() as td:
        run_d = Path(td)
        (run_d / "data").mkdir(parents=True)
        (run_d / "data" / "tokenizer.model").write_bytes(b"spm-model-bytes")
        out_default = zh_pack.resolve_pack_output(run_d, "train.0", long_context=False)
        assert out_default == run_d / "data"
        out_long = zh_pack.resolve_pack_output(run_d, "train.0", long_context=True)
        assert out_long == run_d / "data-long"
        assert (out_long / "tokenizer.model").read_bytes() == b"spm-model-bytes"
        (out_long / "train.0.bin").write_bytes(b"\x00\x00")
        try:
            zh_pack.resolve_pack_output(
                run_d, "train.0", long_context=True, overwrite=False
            )
            raise AssertionError("expected FileExistsError without --overwrite")
        except FileExistsError:
            pass
        assert (
            zh_pack.resolve_pack_output(
                run_d, "train.0", long_context=True, overwrite=True
            )
            == out_long
        )
        # Mismatched existing tokenizer.model in out_dir must fail loudly
        (out_long / "tokenizer.model").write_bytes(b"different-spm")
        try:
            zh_pack.resolve_pack_output(
                run_d, "train.1", long_context=True, overwrite=False
            )
            raise AssertionError("expected ValueError on tokenizer mismatch in ZH")
        except ValueError as e:
            assert "Tokenizer mismatch" in str(e)

        # Same copy/verify & overwrite guard in EN pack.py
        out_long_en = en_pack.resolve_pack_output(
            run_d, "train.0", long_context=True, out_dir=str(run_d / "en-long")
        )
        assert out_long_en == run_d / "en-long" / "train.0.bin"
        assert (
            run_d / "en-long" / "tokenizer.model"
        ).read_bytes() == b"spm-model-bytes"
        out_long_en.write_bytes(b"\x00\x00")
        try:
            en_pack.resolve_pack_output(
                run_d,
                "train.0",
                long_context=True,
                out_dir=str(run_d / "en-long"),
                overwrite=False,
            )
            raise AssertionError("expected FileExistsError in EN without --overwrite")
        except FileExistsError:
            pass
        assert (
            en_pack.resolve_pack_output(
                run_d,
                "train.0",
                long_context=True,
                out_dir=str(run_d / "en-long"),
                overwrite=True,
            )
            == out_long_en
        )
        (run_d / "en-long" / "tokenizer.model").write_bytes(b"different-en-spm")
        try:
            en_pack.resolve_pack_output(
                run_d,
                "train.1",
                long_context=True,
                out_dir=str(run_d / "en-long"),
                overwrite=False,
            )
            raise AssertionError("expected ValueError on tokenizer mismatch in EN")
        except ValueError as e:
            assert "Tokenizer mismatch" in str(e)


if __name__ == "__main__":
    test_init_from_and_no_mtp()
    print("PASS test_init_from_and_no_mtp")
    test_discover_and_verify_replay_shards()
    print("PASS test_discover_and_verify_replay_shards")
    test_replay_dir_batch_mixing()
    print("PASS test_replay_dir_batch_mixing")
    test_stochastic_rounding_and_prefetch_determinism()
    print("PASS test_stochastic_rounding_and_prefetch_determinism")
    test_short_run_wsd_qat_schedule()
    print("PASS test_short_run_wsd_qat_schedule")
    test_schedule_validation_and_single_process()
    print("PASS test_schedule_validation_and_single_process")
    test_long_context_packing_helpers()
    print("PASS test_long_context_packing_helpers")
