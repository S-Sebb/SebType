//! Comprehensive Rust unit & integration tests for `sebtype-lm`.
//! Ports ALL tests from `engines/sebtype-lm/rt/sblm_rt_test.cpp` and `engines/sebtype-lm/ja_lm_test.cpp`,
//! plus `trim()`, `stale` cancellation, and real-model SIMD/tree/ranking parity tests on
//! `engines/sebtype-lm/{chinese,japanese,english}.sblm`.
//! Apache-2.0, SebType.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use sebtype_lm::format::{
    f32_to_fp16_scalar, fp16_to_f32_scalar, ActQ8, BlockQ4_0, BlockQ4_0_4x8, BlockQ8_0, Dtype,
    PieceType, SblmHeader, SblmTensorDesc, SblmVocabEntry, FLAG_ADD_DUMMY_PREFIX,
    FLAG_HAS_BOUNDARY_HEAD, FLAG_HAS_CANON_CONV, FLAG_HAS_NGRAM, FLAG_HAS_QK_NORM,
    FLAG_LINEAR_Q4_4X8, FLAG_NGRAM_Q4, FLAG_TOKENIZER_BPE, SBLM_HEADER_SIZE, SBLM_MAGIC,
    SBLM_TENSOR_DESC_SIZE, SBLM_VERSION,
};
use sebtype_lm::{
    detect_kernels, rank, scalar_kernels, BatchItem, Candidate, EnglishLm, JaLm, KernelOps, Model,
    PieceScores, ScopedBatch, Session, ThreadPool, ZhLm, EVAL_CANCELLED,
};

// Simple deterministic PRNG (xorshift64* + Box-Muller) so tests have zero external crate deps.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_f32_unit(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32 + 1.0) / ((1u64 << 24) as f32 + 1.0)
    }

    fn uniform(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32_unit()
    }

    fn normal(&mut self, std: f32) -> f32 {
        let u1 = self.next_f32_unit().max(1e-7);
        let u2 = self.next_f32_unit();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f32::consts::PI * u2).cos() * std
    }
}

fn align64(n: usize) -> usize {
    (n + 63) & !63
}

fn pad_to(buf: &mut Vec<u8>, target: usize) {
    if buf.len() < target {
        buf.resize(target, 0);
    }
}

fn temp_path(name: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("sblm_rs_test_{pid}_{n}_{name}"))
}

fn repo_model_path(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../engines/sebtype-lm")
        .join(file)
}

/// Build a valid synthetic in-memory `.sblm` v1 model (char-level or BPE) matching `makeSyntheticSblm`.
fn make_synthetic_sblm(
    is_bpe: bool,
    use_conv: bool,
    use_ngram: bool,
    use_qk_norm: bool,
    seed: u64,
    max_ctx: u32,
) -> Vec<u8> {
    let mut rng = Rng::new(seed);

    let n_layers = 2u32;
    let d = 64u32;
    let f = 128u32;
    let n_heads = 4u32;
    let n_kv = 2u32;
    let head_dim = d / n_heads;
    let kv_dim = n_kv * head_dim;
    let ng_buckets = if use_ngram { 256u32 } else { 0u32 };
    let ng_dim = if use_ngram { 32u32 } else { 0u32 };
    let conv_k = if use_conv { 4u32 } else { 0u32 };

    struct PieceSpec {
        raw: String,
        ptype: PieceType,
        score: f32,
    }
    let special_type = if is_bpe {
        PieceType::Control
    } else {
        PieceType::UserDefined
    };
    let mut vocab = vec![
        PieceSpec {
            raw: "<unk>".into(),
            ptype: PieceType::Unknown,
            score: 0.0,
        },
        PieceSpec {
            raw: "<s>".into(),
            ptype: PieceType::Control,
            score: 0.0,
        },
        PieceSpec {
            raw: "</s>".into(),
            ptype: PieceType::Control,
            score: 0.0,
        },
        PieceSpec {
            raw: "<T>".into(),
            ptype: special_type,
            score: 0.0,
        },
        PieceSpec {
            raw: "<S>".into(),
            ptype: special_type,
            score: 0.0,
        },
        PieceSpec {
            raw: "<E>".into(),
            ptype: special_type,
            score: 0.0,
        },
        PieceSpec {
            raw: "<B>".into(),
            ptype: special_type,
            score: 0.0,
        },
        PieceSpec {
            raw: "\u{2581}".into(),
            ptype: PieceType::Normal,
            score: -1.0,
        },
    ];
    for c in b'a'..=b'z' {
        vocab.push(PieceSpec {
            raw: (c as char).to_string(),
            ptype: PieceType::Normal,
            score: -2.0,
        });
    }
    vocab.push(PieceSpec {
        raw: "'".into(),
        ptype: PieceType::Normal,
        score: -2.0,
    });

    if is_bpe {
        let bpe_pieces: &[(&str, f32)] = &[
            ("\u{2581}h", -0.5),
            ("\u{2581}he", -0.4),
            ("\u{2581}hel", -0.3),
            ("\u{2581}hell", -0.2),
            ("\u{2581}hello", -0.1),
            ("\u{2581}world", -0.1),
            ("\u{2581}the", -0.1),
            ("\u{2581}don", -0.1),
            ("\u{2581}i", -0.1),
            ("\u{2581}wo", -0.5),
            ("\u{2581}wor", -0.4),
            ("\u{2581}worl", -0.3),
            ("\u{2581}t", -0.6),
            ("\u{2581}th", -0.5),
            ("\u{2581}d", -0.6),
            ("\u{2581}do", -0.5),
            ("W", -2.0),
            ("\u{2581}W", -0.6),
            ("\u{2581}Wo", -0.5),
            ("\u{2581}Wor", -0.4),
            ("\u{2581}Worl", -0.3),
            ("\u{2581}World", -0.1),
            ("ll", -0.4),
        ];
        for &(raw, score) in bpe_pieces {
            vocab.push(PieceSpec {
                raw: raw.into(),
                ptype: PieceType::Normal,
                score,
            });
        }
    } else {
        let cjk = [
            "你", "好", "我", "们", "今", "天", "中", "国", "は", "が", "の", "を", "東", "京",
            "あ", "い", "。", "！", "？", "，", "、", "…", "!", "?", ".",
        ];
        for s in cjk {
            vocab.push(PieceSpec {
                raw: s.into(),
                ptype: PieceType::Normal,
                score: 0.0,
            });
        }
    }
    for b in 0..=255u8 {
        vocab.push(PieceSpec {
            raw: format!("<0x{b:02X}>"),
            ptype: PieceType::Byte,
            score: 0.0,
        });
    }
    let v = vocab.len() as u32;

    let mut vocab_blob = Vec::new();
    let mut str_pool = Vec::new();
    for p in &vocab {
        let e = SblmVocabEntry {
            str_offset: str_pool.len() as u32,
            str_len: p.raw.len() as u16,
            piece_type: p.ptype as u8,
            reserved: 0,
            score: p.score,
        };
        vocab_blob.extend_from_slice(&e.to_bytes());
        str_pool.extend_from_slice(p.raw.as_bytes());
    }
    vocab_blob.extend_from_slice(&str_pool);

    struct TensorSpec {
        name: String,
        dtype: Dtype,
        n_dims: u32,
        d0: u32,
        d1: u32,
        data: Vec<u8>,
    }
    let mut tensors: Vec<TensorSpec> = Vec::new();

    let make_f32 = |rng: &mut Rng,
                    tensors: &mut Vec<TensorSpec>,
                    name: String,
                    d0: u32,
                    d1: u32,
                    ones: bool| {
        let n = (d0 as usize) * (d1 as usize);
        let mut data = Vec::with_capacity(n * 4);
        for _ in 0..n {
            let val = if ones {
                0.9 + 0.2 * rng.normal(0.08).abs()
            } else {
                rng.normal(0.08)
            };
            data.extend_from_slice(&val.to_le_bytes());
        }
        tensors.push(TensorSpec {
            name,
            dtype: Dtype::F32,
            n_dims: if d1 == 1 { 1 } else { 2 },
            d0,
            d1,
            data,
        });
    };

    let make_q8 = |rng: &mut Rng, tensors: &mut Vec<TensorSpec>, name: String, r: u32, c: u32| {
        let nb = (c / 32) as usize;
        let count = (r as usize) * nb;
        let mut data = Vec::with_capacity(count * 34);
        let scale = f32_to_fp16_scalar(0.015).to_le_bytes();
        for _ in 0..count {
            data.extend_from_slice(&scale);
            for _ in 0..32 {
                let q = ((rng.normal(0.08) * 800.0) as i32).clamp(-127, 127) as i8;
                data.push(q as u8);
            }
        }
        tensors.push(TensorSpec {
            name,
            dtype: Dtype::Q8_0,
            n_dims: 2,
            d0: r,
            d1: c,
            data,
        });
    };

    let make_q4 = |rng: &mut Rng, tensors: &mut Vec<TensorSpec>, name: String, r: u32, c: u32| {
        let nb = (c / 32) as usize;
        let count = (r as usize) * nb;
        let mut data = Vec::with_capacity(count * 18);
        let scale = f32_to_fp16_scalar(0.02).to_le_bytes();
        for _ in 0..count {
            data.extend_from_slice(&scale);
            for _ in 0..16 {
                data.push((rng.next_u64() & 0xFF) as u8);
            }
        }
        tensors.push(TensorSpec {
            name,
            dtype: Dtype::Q4_0,
            n_dims: 2,
            d0: r,
            d1: c,
            data,
        });
    };

    let make_q4_4x8 =
        |rng: &mut Rng, tensors: &mut Vec<TensorSpec>, name: String, r: u32, c: u32| {
            let ng = (r / 4) as usize;
            let nb = (c / 32) as usize;
            let count = ng * nb;
            let mut data = Vec::with_capacity(count * 72);
            let scale = f32_to_fp16_scalar(0.018).to_le_bytes();
            for _ in 0..count {
                for _ in 0..4 {
                    data.extend_from_slice(&scale);
                }
                for _ in 0..64 {
                    data.push((rng.next_u64() & 0xFF) as u8);
                }
            }
            tensors.push(TensorSpec {
                name,
                dtype: Dtype::Q4_0_4x8,
                n_dims: 2,
                d0: r,
                d1: c,
                data,
            });
        };

    make_q8(&mut rng, &mut tensors, "tok_emb".into(), v, d);
    make_f32(&mut rng, &mut tensors, "final_norm".into(), d, 1, true);
    if use_ngram {
        make_q4(
            &mut rng,
            &mut tensors,
            "ngram.table".into(),
            ng_buckets,
            ng_dim,
        );
        make_f32(
            &mut rng,
            &mut tensors,
            "ngram.proj".into(),
            d,
            3 * ng_dim,
            false,
        );
        make_f32(&mut rng, &mut tensors, "ngram.norm".into(), d, 1, true);
        tensors.push(TensorSpec {
            name: "ngram.gate".into(),
            dtype: Dtype::F32,
            n_dims: 1,
            d0: 1,
            d1: 1,
            data: 0.25f32.to_le_bytes().to_vec(),
        });
    }
    for l in 0..n_layers {
        let p = format!("blk.{l}.");
        if use_conv {
            make_f32(
                &mut rng,
                &mut tensors,
                format!("{p}canon"),
                conv_k,
                d,
                false,
            );
        }
        make_f32(&mut rng, &mut tensors, format!("{p}norm1"), d, 1, true);
        make_q4_4x8(&mut rng, &mut tensors, format!("{p}wq"), d, d);
        make_q4_4x8(&mut rng, &mut tensors, format!("{p}wk"), kv_dim, d);
        make_q4_4x8(&mut rng, &mut tensors, format!("{p}wv"), kv_dim, d);
        make_q4_4x8(&mut rng, &mut tensors, format!("{p}wo"), d, d);
        if use_qk_norm {
            make_f32(
                &mut rng,
                &mut tensors,
                format!("{p}q_norm"),
                head_dim,
                1,
                true,
            );
            make_f32(
                &mut rng,
                &mut tensors,
                format!("{p}k_norm"),
                head_dim,
                1,
                true,
            );
        }
        make_f32(&mut rng, &mut tensors, format!("{p}norm2"), d, 1, true);
        make_q4_4x8(&mut rng, &mut tensors, format!("{p}w_gate"), f, d);
        make_q4_4x8(&mut rng, &mut tensors, format!("{p}w_up"), f, d);
        make_q4_4x8(&mut rng, &mut tensors, format!("{p}w_down"), d, f);
    }

    let vocab_off = align64(SBLM_HEADER_SIZE);
    let tensors_off = align64(vocab_off + vocab_blob.len());
    let data_off = align64(tensors_off + tensors.len() * SBLM_TENSOR_DESC_SIZE);

    let mut cur = data_off;
    let mut descs = Vec::with_capacity(tensors.len());
    for t in &tensors {
        cur = align64(cur);
        let mut name = [0u8; 32];
        let nb = t.name.as_bytes();
        let copy_len = nb.len().min(31);
        name[..copy_len].copy_from_slice(&nb[..copy_len]);
        descs.push(SblmTensorDesc {
            name,
            dtype: t.dtype as u32,
            n_dims: t.n_dims,
            dims: [t.d0, t.d1],
            offset: cur as u64,
            n_bytes: t.data.len() as u64,
        });
        cur += t.data.len();
    }
    let total_size = align64(cur);

    let mut flags = FLAG_LINEAR_Q4_4X8;
    if use_qk_norm {
        flags |= FLAG_HAS_QK_NORM;
    }
    if use_conv {
        flags |= FLAG_HAS_CANON_CONV;
    }
    if use_ngram {
        flags |= FLAG_HAS_NGRAM | FLAG_NGRAM_Q4;
    }
    if !is_bpe {
        flags |= FLAG_HAS_BOUNDARY_HEAD;
    } else {
        flags |= FLAG_TOKENIZER_BPE | FLAG_ADD_DUMMY_PREFIX;
    }

    let hdr = SblmHeader {
        magic: SBLM_MAGIC,
        version: SBLM_VERSION,
        flags,
        vocab_size: v,
        n_layers,
        d_model: d,
        ffn_dim: f,
        n_heads,
        n_kv_heads: n_kv,
        head_dim,
        max_ctx,
        rope_theta: 10000.0,
        rms_norm_eps: 1e-6,
        ngram_buckets: ng_buckets,
        ngram_dim: ng_dim,
        conv_kernel: conv_k,
        bos_id: 1,
        eos_id: 2,
        unk_id: 0,
        tok_t_id: 3,
        tok_s_id: 4,
        tok_e_id: if is_bpe { -1 } else { 5 },
        tok_b_id: if is_bpe { -1 } else { 6 },
        n_tensors: tensors.len() as u32,
        vocab_offset: vocab_off as u64,
        vocab_bytes: vocab_blob.len() as u64,
        tensors_offset: tensors_off as u64,
        data_offset: data_off as u64,
    };

    let mut out = Vec::with_capacity(total_size);
    out.extend_from_slice(&hdr.to_bytes());
    pad_to(&mut out, vocab_off);
    out.extend_from_slice(&vocab_blob);
    pad_to(&mut out, tensors_off);
    for desc in &descs {
        out.extend_from_slice(&desc.to_bytes());
    }
    for (i, t) in tensors.iter().enumerate() {
        pad_to(&mut out, descs[i].offset as usize);
        out.extend_from_slice(&t.data);
    }
    pad_to(&mut out, total_size);
    out
}

fn s(vals: &[&str]) -> Vec<String> {
    vals.iter().map(|v| (*v).to_string()).collect()
}

fn all_japanese_chars(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    for ch in s.chars() {
        let cp = ch as u32;
        let ok = (0x3400..=0x4dbf).contains(&cp)
            || (0x4e00..=0x9fff).contains(&cp)
            || (0x3041..=0x3096).contains(&cp)
            || (0x30a1..=0x30f6).contains(&cp)
            || cp == 0x30fc
            || cp == 0x3005;
        if !ok {
            return false;
        }
    }
    true
}

// ============================================================================
// Runtime math & forward-pass unit tests
// ============================================================================

#[test]
fn test_fp16_roundtrip() {
    let vals = [0.0f32, -0.0, 1.0, -1.0, 0.5, 0.0001, 65504.0, -12.375, 1e-5];
    for v in vals {
        let h = f32_to_fp16_scalar(v);
        let r = fp16_to_f32_scalar(h);
        let tol = 1e-4f32.max(v.abs() * 2e-3);
        assert!(
            (r - v).abs() <= tol,
            "fp16 roundtrip error for {v}: got {r}"
        );
    }
    let subnormals: [f32; 8] = [
        2.0f32.powi(-25),
        2.0f32.powi(-25) * 1.0001,
        3.0 * 2.0f32.powi(-25),
        5.0 * 2.0f32.powi(-25),
        2.0f32.powi(-14) - 2.0f32.powi(-25),
        -3.0 * 2.0f32.powi(-25),
        2.0f32.powi(-26),
        -2.0f32.powi(-26),
    ];
    let mut hw_out = [0u16; 8];
    detect_kernels().f32_to_fp16(&subnormals, &mut hw_out);
    for i in 0..8 {
        let sc = f32_to_fp16_scalar(subnormals[i]);
        assert_eq!(sc, hw_out[i], "subnormal {i} mismatch");
    }
}

#[test]
fn test_scaled_fp16_and_canon_kernels() {
    let sc = scalar_kernels();
    let hw = detect_kernels();
    let n = 37usize;
    let mut rng = Rng::new(2026);

    let mut normal_src: Vec<f32> = (0..n).map(|_| rng.uniform(-1000.0, 1000.0)).collect();
    normal_src[0] = 0.0;
    normal_src[1] = -0.0;
    normal_src[2] = 32768.0;
    let mut h_sc = vec![0u16; n];
    let mut h_hw = vec![0u16; n];
    let s_sc = sc.f32_to_scaled_fp16(&normal_src, &mut h_sc);
    let s_hw = hw.f32_to_scaled_fp16(&normal_src, &mut h_hw);
    assert_eq!(s_sc, 1.0);
    assert_eq!(s_hw, 1.0);
    for i in 0..n {
        assert_eq!(h_sc[i], h_hw[i]);
        let r = fp16_to_f32_scalar(h_hw[i]) * s_hw;
        let tol = 1e-4f32.max(normal_src[i].abs() * 1e-3);
        assert!((r - normal_src[i]).abs() <= tol);
    }

    let mut big_src: Vec<f32> = (0..n).map(|_| rng.uniform(-1e6, 1e6)).collect();
    big_src[0] = 2.5e12;
    big_src[1] = -1.25e12;
    let bs_sc = sc.f32_to_scaled_fp16(&big_src, &mut h_sc);
    let bs_hw = hw.f32_to_scaled_fp16(&big_src, &mut h_hw);
    assert!(bs_sc > 1.0 && bs_sc == bs_hw);
    // Power of two check: mantissa bits are all zero
    assert_eq!(bs_hw.to_bits() & 0x007F_FFFF, 0);
    for i in 0..n {
        assert_eq!(h_sc[i], h_hw[i]);
        assert!((fp16_to_f32_scalar(h_hw[i]) * bs_hw).is_finite());
    }
    assert!((fp16_to_f32_scalar(h_hw[0]) * bs_hw - big_src[0]).abs() <= big_src[0].abs() * 2e-3);

    let mut xm_sc: Vec<f32> = (0..n).map(|_| rng.uniform(-1000.0, 1000.0)).collect();
    let mut xm_hw = xm_sc.clone();
    let w0: Vec<f32> = (0..n).map(|_| rng.uniform(-0.1, 0.1)).collect();
    let w1: Vec<f32> = (0..n).map(|_| rng.uniform(-0.1, 0.1)).collect();
    let w2: Vec<f32> = (0..n).map(|_| rng.uniform(-0.1, 0.1)).collect();
    let w3: Vec<f32> = (0..n).map(|_| rng.uniform(-0.1, 0.1)).collect();
    let mut c1 = vec![0u16; n];
    let mut c2 = vec![0u16; n];
    let mut c3 = vec![0u16; n];
    let s1 = hw.f32_to_scaled_fp16(&normal_src, &mut c1);
    let s2 = hw.f32_to_scaled_fp16(&big_src, &mut c2);
    let s3 = hw.f32_to_scaled_fp16(&normal_src, &mut c3);
    sc.canon_conv_add(
        &mut xm_sc,
        Some((&c1, s1)),
        Some((&c2, s2)),
        Some((&c3, s3)),
        &w0,
        &w1,
        &w2,
        &w3,
    );
    hw.canon_conv_add(
        &mut xm_hw,
        Some((&c1, s1)),
        Some((&c2, s2)),
        Some((&c3, s3)),
        &w0,
        &w1,
        &w2,
        &w3,
    );
    for i in 0..n {
        let tol = 1e-3f32.max(xm_sc[i].abs() * 1e-5);
        assert!(xm_hw[i].is_finite() && (xm_sc[i] - xm_hw[i]).abs() <= tol);
    }
}

#[test]
fn test_threadpool() {
    for polling in [false, true] {
        for threads in [1usize, 2, 4] {
            let mut pool = ThreadPool::new(threads, polling);
            let out: Vec<AtomicUsize> = (0..1024).map(|_| AtomicUsize::new(0)).collect();
            pool.parallel_for(1024, 16, |b, e| {
                for (i, slot) in out.iter().enumerate().take(e).skip(b) {
                    slot.store(i * 3 + 7, Ordering::Relaxed);
                }
            });
            for (i, slot) in out.iter().enumerate() {
                assert_eq!(slot.load(Ordering::Relaxed), i * 3 + 7);
            }
            let sizes = [1usize, 2, 3, 4, 5, 8, 12, 64];
            for iter in 0..500usize {
                if iter % 10 == 0 {
                    let mut guard = ScopedBatch::new(&mut pool);
                    for &sz in &sizes {
                        let v: Vec<AtomicUsize> = (0..sz).map(|_| AtomicUsize::new(0)).collect();
                        guard.parallel_for(sz, 2, |b, e| {
                            for (i, slot) in v.iter().enumerate().take(e).skip(b) {
                                slot.store(i + iter, Ordering::Relaxed);
                            }
                        });
                        for (i, slot) in v.iter().enumerate() {
                            assert_eq!(slot.load(Ordering::Relaxed), i + iter);
                        }
                    }
                } else {
                    let sz = sizes[iter % 8];
                    let v: Vec<AtomicUsize> = (0..sz).map(|_| AtomicUsize::new(0)).collect();
                    pool.parallel_for(sz, 2, |b, e| {
                        for (i, slot) in v.iter().enumerate().take(e).skip(b) {
                            slot.store(i + iter, Ordering::Relaxed);
                        }
                    });
                    for (i, slot) in v.iter().enumerate() {
                        assert_eq!(slot.load(Ordering::Relaxed), i + iter);
                    }
                }
            }
        }
    }
}

#[test]
#[cfg(panic = "unwind")]
fn test_threadpool_worker_panic_propagates() {
    let mut pool = ThreadPool::new(4, false);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pool.parallel_for(64, 1, |b, _e| {
            // Partition 0 runs on the calling thread; b > 0 runs on a worker thread.
            if b > 0 {
                panic!("synthetic worker panic");
            }
        });
    }));
    assert!(
        res.is_err(),
        "worker panic must propagate to caller without hanging"
    );

    // Pool must remain usable after propagating a worker panic.
    let out: Vec<AtomicUsize> = (0..64).map(|_| AtomicUsize::new(0)).collect();
    pool.parallel_for(64, 4, |b, e| {
        for (i, slot) in out.iter().enumerate().take(e).skip(b) {
            slot.store(i + 1, Ordering::Relaxed);
        }
    });
    for (i, slot) in out.iter().enumerate() {
        assert_eq!(slot.load(Ordering::Relaxed), i + 1);
    }
}

#[test]
fn test_simd_vs_scalar_kernels() {
    let sc = scalar_kernels();
    let hw = detect_kernels();
    let mut rng = Rng::new(42);

    let k = 128usize;
    let nb = k / 32;
    let rows_q4 = 24usize;
    let rows_q8 = 25usize; // odd row count tests trailing odd row

    let mut w4 = vec![
        BlockQ4_0_4x8 {
            d: [[0; 2]; 4],
            qs: [[0; 16]; 4]
        };
        (rows_q4 / 4) * nb
    ];
    for blk in &mut w4 {
        for r in 0..4 {
            blk.d[r] = f32_to_fp16_scalar(0.03 * (r + 1) as f32).to_le_bytes();
            for q in &mut blk.qs[r] {
                *q = (rng.next_u64() & 0xFF) as u8;
            }
        }
    }
    let mut w8 = vec![
        BlockQ8_0 {
            d: [0; 2],
            qs: [0; 32]
        };
        rows_q8 * nb
    ];
    for blk in &mut w8 {
        blk.d = f32_to_fp16_scalar(0.02).to_le_bytes();
        for q in &mut blk.qs {
            *q = ((rng.next_u64() % 255) as i32 - 127) as i8;
        }
    }

    for m_count in [1usize, 2, 3, 4, 5, 6, 7, 8, 9, 11, 14, 24] {
        let xf: Vec<f32> = (0..m_count * k).map(|_| rng.normal(1.0)).collect();
        let mut a_sc = vec![ActQ8::default(); m_count * nb];
        let mut a_hw = vec![ActQ8::default(); m_count * nb];
        for m in 0..m_count {
            sc.quantize_row_q8(&xf[m * k..(m + 1) * k], &mut a_sc[m * nb..(m + 1) * nb]);
            hw.quantize_row_q8(&xf[m * k..(m + 1) * k], &mut a_hw[m * nb..(m + 1) * nb]);
        }
        for i in 0..a_sc.len() {
            assert!((a_sc[i].d - a_hw[i].d).abs() < 1e-6);
            assert_eq!(a_sc[i].neg8_sum, a_hw[i].neg8_sum);
            assert_eq!(a_sc[i].qs, a_hw[i].qs);
        }

        let mut y4_sc = vec![0.0f32; m_count * rows_q4];
        let mut y4_hw = vec![0.0f32; m_count * rows_q4];
        sc.gemm_q4_0_4x8(&w4, &a_sc, &mut y4_sc, 0, rows_q4 / 4, rows_q4, nb, m_count);
        hw.gemm_q4_0_4x8(&w4, &a_hw, &mut y4_hw, 0, rows_q4 / 4, rows_q4, nb, m_count);
        for i in 0..y4_sc.len() {
            assert!(
                (y4_sc[i] - y4_hw[i]).abs() < 1e-3,
                "gemm_q4 M={m_count} idx={i}"
            );
        }

        let mut y8_sc = vec![0.0f32; m_count * rows_q8];
        let mut y8_hw = vec![0.0f32; m_count * rows_q8];
        sc.gemm_q8_0(&w8, &a_sc, &mut y8_sc, 0, rows_q8, rows_q8, nb, m_count);
        hw.gemm_q8_0(&w8, &a_hw, &mut y8_hw, 0, rows_q8, rows_q8, nb, m_count);
        for i in 0..y8_sc.len() {
            assert!(
                (y8_sc[i] - y8_hw[i]).abs() < 1e-3,
                "gemm_q8 M={m_count} idx={i}"
            );
        }
    }

    let mut dq_sc = vec![0.0f32; k];
    let mut dq_hw = vec![0.0f32; k];
    sc.dequant_q8_0_row(&w8[..nb], &mut dq_sc);
    hw.dequant_q8_0_row(&w8[..nb], &mut dq_hw);
    for i in 0..k {
        assert!((dq_sc[i] - dq_hw[i]).abs() < 1e-6);
    }

    let mut r4 = vec![
        BlockQ4_0 {
            d: f32_to_fp16_scalar(0.05).to_le_bytes(),
            qs: [0; 16]
        };
        nb
    ];
    for blk in &mut r4 {
        for q in &mut blk.qs {
            *q = (rng.next_u64() & 0xFF) as u8;
        }
    }
    sc.dequant_q4_0_row(&r4, &mut dq_sc);
    hw.dequant_q4_0_row(&r4, &mut dq_hw);
    for i in 0..k {
        assert!((dq_sc[i] - dq_hw[i]).abs() < 1e-6);
    }

    let x: Vec<f32> = (0..k).map(|_| rng.normal(1.0)).collect();
    let wn: Vec<f32> = (0..k).map(|_| 0.5 + rng.normal(1.0).abs()).collect();
    let f16: Vec<u16> = (0..k)
        .map(|_| f32_to_fp16_scalar(rng.normal(1.0)))
        .collect();
    let mut n_sc = vec![0.0f32; k];
    let mut n_hw = vec![0.0f32; k];
    sc.rms_norm(&x, &wn, &mut n_sc, 1e-6);
    hw.rms_norm(&x, &wn, &mut n_hw, 1e-6);
    for i in 0..k {
        assert!((n_sc[i] - n_hw[i]).abs() < 1e-5);
    }

    let d_sc = sc.dot_f32_f16(&x, &f16);
    let d_hw = hw.dot_f32_f16(&x, &f16);
    assert!((d_sc - d_hw).abs() < 1e-4);

    let mut a_sc_out = vec![0.25f32; k];
    let mut a_hw_out = vec![0.25f32; k];
    sc.axpy_f32_f16(&mut a_sc_out, &f16, 0.7);
    hw.axpy_f32_f16(&mut a_hw_out, &f16, 0.7);
    for i in 0..k {
        assert!((a_sc_out[i] - a_hw_out[i]).abs() < 1e-5);
    }

    // Also verify matvec_f32 on non-multiple-of-4/8 sizes
    let rows = 13usize;
    let cols = 37usize;
    let wm: Vec<f32> = (0..rows * cols).map(|_| rng.normal(0.5)).collect();
    let xm: Vec<f32> = (0..cols).map(|_| rng.normal(0.5)).collect();
    let mut ym_sc = vec![0.0f32; rows];
    let mut ym_hw = vec![0.0f32; rows];
    sc.matvec_f32(&wm, &xm, &mut ym_sc);
    hw.matvec_f32(&wm, &xm, &mut ym_hw);
    for i in 0..rows {
        assert!((ym_sc[i] - ym_hw[i]).abs() < 1e-4);
    }

    // Verify swiglu_f32 across normal + extreme values (non-multiple-of-8 length).
    let sw_n = 135usize;
    let mut gate: Vec<f32> = (0..sw_n).map(|_| rng.normal(4.0)).collect();
    let up: Vec<f32> = (0..sw_n).map(|_| rng.normal(2.0)).collect();
    gate[0] = -100.0;
    gate[1] = -20.0;
    gate[2] = 0.0;
    gate[3] = 20.0;
    gate[4] = 100.0;
    let mut sw_sc = vec![0.0f32; sw_n];
    let mut sw_hw = vec![0.0f32; sw_n];
    sc.swiglu_f32(&gate, &up, &mut sw_sc);
    hw.swiglu_f32(&gate, &up, &mut sw_hw);
    for i in 0..sw_n {
        let tol = 1e-5f32.max(sw_sc[i].abs() * 1e-5);
        assert!(
            (sw_sc[i] - sw_hw[i]).abs() <= tol,
            "swiglu[{i}]: sc={} hw={}",
            sw_sc[i],
            sw_hw[i]
        );
    }

    // Verify softmax_inplace on non-multiple-of-8 length.
    let sm_n = 53usize;
    let sm_init: Vec<f32> = (0..sm_n).map(|_| rng.normal(5.0)).collect();
    let sm_max = sm_init.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut sm_sc = sm_init.clone();
    let mut sm_hw = sm_init;
    sc.softmax_inplace(&mut sm_sc, sm_max);
    hw.softmax_inplace(&mut sm_hw, sm_max);
    let sum_hw: f32 = sm_hw.iter().sum();
    assert!((sum_hw - 1.0).abs() < 1e-5, "softmax sum={sum_hw}");
    for i in 0..sm_n {
        assert!(
            (sm_sc[i] - sm_hw[i]).abs() < 1e-5,
            "softmax[{i}]: sc={} hw={}",
            sm_sc[i],
            sm_hw[i]
        );
    }

    // Verify log_norm_f32 with sparse active logits (realistic LM distribution) and boundary skip indices.
    let ln_n = 259usize;
    let mut logits: Vec<f32> = (0..ln_n).map(|_| -25.0 + rng.normal(3.0)).collect();
    logits[5] = 12.5;
    logits[6] = 11.8; // boundary token candidate
    logits[120] = 10.2;
    logits[258] = 9.4;
    for skip in [0usize, 5, 6, 120, 258, 259, 999] {
        for delta in [16.0f32, 18.0f32] {
            let ln_sc = sc.log_norm_f32(&logits, skip, delta);
            let ln_hw = hw.log_norm_f32(&logits, skip, delta);
            assert!(
                (ln_sc - ln_hw).abs() < 1e-5,
                "log_norm skip={skip} delta={delta}: sc={ln_sc} hw={ln_hw}"
            );
        }
    }
}

#[test]
fn test_tree_kv_cache_and_canon_and_ngram_parity() {
    let bytes = make_synthetic_sblm(false, true, true, true, 1337, 128);
    let model = Arc::new(Model::from_buffer(bytes).expect("open_buffer failed"));
    let v = model.tokenizer().vocab_size();

    let prefix = [1, 8, 9, 10, 11];
    let branch_a = [12, 13, 14, 15];
    let branch_b = [12, 1, 16, 17]; // tests mid-sequence bos_id N-gram boundary reset

    let eval_sequential = |seq: &[i32], ops: &'static KernelOps| -> Vec<f32> {
        let mut sess = Session::new(Arc::clone(&model), 1, false, 64, Some(ops));
        let mut all_logits = vec![0.0f32; seq.len() * v];
        let mut parent = -1i32;
        for (i, &tok) in seq.iter().enumerate() {
            let c = sess.alloc_cell(tok, parent);
            let mut l = Vec::new();
            assert_eq!(
                sess.eval_batch(
                    &[BatchItem {
                        cell: c,
                        need_logits: true
                    }],
                    &mut l
                ),
                1
            );
            all_logits[i * v..(i + 1) * v].copy_from_slice(&l);
            parent = c;
        }
        all_logits
    };

    let mut seq_a = prefix.to_vec();
    seq_a.extend_from_slice(&branch_a);
    let mut seq_b = prefix.to_vec();
    seq_b.extend_from_slice(&branch_b);

    let ref_a_scalar = eval_sequential(&seq_a, scalar_kernels());
    let ref_a_hw = eval_sequential(&seq_a, detect_kernels());
    let ref_b_hw = eval_sequential(&seq_b, detect_kernels());

    let max_simd_diff = ref_a_scalar
        .iter()
        .zip(&ref_a_hw)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(max_simd_diff < 5e-3, "scalar vs SIMD diff {max_simd_diff}");

    let mut tree_sess = Session::new(Arc::clone(&model), 2, false, 64, None);
    let mut p_batch = Vec::new();
    let mut p_cell = -1i32;
    for &t in &prefix {
        p_cell = tree_sess.alloc_cell(t, p_cell);
        p_batch.push(BatchItem {
            cell: p_cell,
            need_logits: false,
        });
    }
    let mut dummy = Vec::new();
    assert_eq!(tree_sess.eval_batch(&p_batch, &mut dummy), 0);

    let c12 = tree_sess.alloc_cell(12, p_cell);
    let a13 = tree_sess.alloc_cell(13, c12);
    let a14 = tree_sess.alloc_cell(14, a13);
    let a15 = tree_sess.alloc_cell(15, a14);
    let b1 = tree_sess.alloc_cell(1, c12);
    let b16 = tree_sess.alloc_cell(16, b1);
    let b17 = tree_sess.alloc_cell(17, b16);

    let tree_items = [
        BatchItem {
            cell: c12,
            need_logits: true,
        },
        BatchItem {
            cell: a13,
            need_logits: true,
        },
        BatchItem {
            cell: a14,
            need_logits: true,
        },
        BatchItem {
            cell: a15,
            need_logits: true,
        },
        BatchItem {
            cell: b1,
            need_logits: true,
        },
        BatchItem {
            cell: b16,
            need_logits: true,
        },
        BatchItem {
            cell: b17,
            need_logits: true,
        },
    ];
    let mut tree_logits = Vec::new();
    assert_eq!(tree_sess.eval_batch(&tree_items, &mut tree_logits), 7);

    let mut max_tree_diff = 0.0f32;
    for step in 0..4 {
        let got = &tree_logits[step * v..(step + 1) * v];
        let r = &ref_a_hw[(prefix.len() + step) * v..(prefix.len() + step + 1) * v];
        for i in 0..v {
            max_tree_diff = max_tree_diff.max((got[i] - r[i]).abs());
        }
    }
    for step in 1..4 {
        let got = &tree_logits[(3 + step) * v..(4 + step) * v];
        let r = &ref_b_hw[(prefix.len() + step) * v..(prefix.len() + step + 1) * v];
        for i in 0..v {
            max_tree_diff = max_tree_diff.max((got[i] - r[i]).abs());
        }
    }
    assert!(max_tree_diff < 1e-4, "tree vs seq diff {max_tree_diff}");

    tree_sess.free_cells(&[c12, a13, a14, a15, b1, b16, b17]);
    assert_eq!(tree_sess.used_cells(), prefix.len());

    // Trim preserves active prefix KV cache and subsequent eval matches
    tree_sess.trim();
    let c12_after = tree_sess.alloc_cell(12, p_cell);
    let mut after_logits = Vec::new();
    assert_eq!(
        tree_sess.eval_batch(
            &[BatchItem {
                cell: c12_after,
                need_logits: true
            }],
            &mut after_logits
        ),
        1
    );
    let r = &ref_a_hw[prefix.len() * v..(prefix.len() + 1) * v];
    let trim_diff = after_logits
        .iter()
        .zip(r)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        trim_diff < 1e-4,
        "trim broke active prefix KV cache: diff={trim_diff}"
    );

    // Ancestor chain generation guard
    let mut guard_sess = Session::new(Arc::clone(&model), 1, false, 16, None);
    let c0 = guard_sess.alloc_cell(1, -1);
    let c1 = guard_sess.alloc_cell(8, c0);
    let c2 = guard_sess.alloc_cell(9, c1);
    let mut tmp = Vec::new();
    assert_eq!(
        guard_sess.eval_batch(
            &[
                BatchItem {
                    cell: c0,
                    need_logits: false
                },
                BatchItem {
                    cell: c1,
                    need_logits: false
                },
                BatchItem {
                    cell: c2,
                    need_logits: true
                },
            ],
            &mut tmp
        ),
        1
    );
    guard_sess.free_cell(c1);
    assert_eq!(
        guard_sess.eval_batch(
            &[BatchItem {
                cell: c2,
                need_logits: true
            }],
            &mut tmp
        ),
        -1
    );
    let reused = guard_sess.alloc_cell(10, -1);
    assert_eq!(reused, c1);
    assert_eq!(
        guard_sess.eval_batch(
            &[BatchItem {
                cell: c2,
                need_logits: true
            }],
            &mut tmp
        ),
        -1
    );
    guard_sess.free_cell(reused);
    let reused_same_pos = guard_sess.alloc_cell(11, c0);
    assert_eq!(reused_same_pos, c1);
    assert_eq!(
        guard_sess.eval_batch(
            &[BatchItem {
                cell: c2,
                need_logits: true
            }],
            &mut tmp
        ),
        -1
    );
}

#[test]
fn test_loader_validation_hardening() {
    let good = make_synthetic_sblm(false, true, true, true, 777, 128);

    // 1. Truncated header and payload
    assert!(Model::from_buffer(good[..64].to_vec()).is_none());
    assert!(Model::from_buffer(good[..good.len() - 128].to_vec()).is_none());

    // 2. Overflowing n_heads * head_dim
    {
        let mut buf = good.clone();
        let mut hdr = SblmHeader::parse(&buf).unwrap();
        hdr.n_heads = 0x10001;
        hdr.head_dim = 0x10000;
        buf[..SBLM_HEADER_SIZE].copy_from_slice(&hdr.to_bytes());
        assert!(Model::from_buffer(buf).is_none());
    }

    // 3. Out-of-range special token IDs
    for mode in 0..3 {
        let mut buf = good.clone();
        let mut hdr = SblmHeader::parse(&buf).unwrap();
        match mode {
            0 => hdr.tok_b_id = hdr.vocab_size as i32,
            1 => hdr.bos_id = -2,
            _ => hdr.unk_id = -1,
        }
        buf[..SBLM_HEADER_SIZE].copy_from_slice(&hdr.to_bytes());
        assert!(Model::from_buffer(buf).is_none());
    }

    // 4. Misaligned F32 tensor (non-4-byte-aligned APK slice offset)
    {
        let mis_file = temp_path("misaligned.apk");
        let mut data = vec![0u8; 4097];
        data.extend_from_slice(&good);
        fs::write(&mis_file, &data).unwrap();
        assert!(Model::from_file(&mis_file, 4097, good.len() as i64).is_none());
        let _ = fs::remove_file(&mis_file);
    }

    // 5. Model::close() clears tokenizer state
    {
        let mut m = Model::new();
        assert!(m.open_buffer(good));
        assert!(m.tokenizer().vocab_size() > 0);
        m.close();
        assert!(!m.is_valid());
        assert_eq!(m.tokenizer().vocab_size(), 0);
    }
}

#[test]
fn test_mmap_offset_and_wrappers() {
    let zh_bytes = make_synthetic_sblm(false, true, true, true, 101, 128);
    let en_bytes = make_synthetic_sblm(true, true, true, true, 202, 128);

    let zh_apk = temp_path("zh.apk");
    let en_file = temp_path("en.sblm");
    // 4-byte-aligned, non-page-aligned offset (4096 + 4) exercises page/granularity rounding
    // in mmap_file_slice on Linux, Android (4 KiB / 16 KiB pages), and Windows (64 KiB granularity).
    let apk_offset = 4096i64 + 4;
    {
        let mut blob = vec![0x5Au8; apk_offset as usize];
        blob.extend_from_slice(&zh_bytes);
        blob.extend_from_slice(&[0x3Cu8; 512]);
        fs::write(&zh_apk, &blob).unwrap();
    }
    fs::write(&en_file, &en_bytes).unwrap();

    assert!(Model::from_buffer(vec![0, 1, 2, 3]).is_none());

    // ZH wrapper with non-page-aligned APK offset/length + stale cancellation + trim
    {
        let mut zh = ZhLm::open(&zh_apk, 2, false, apk_offset, zh_bytes.len() as i64).unwrap();
        zh.prime("你好").unwrap();
        let sc1 = zh.score("你好", "women", &s(&["我们", "今天"])).unwrap();
        assert_eq!(sc1.len(), 2);
        assert!(sc1[0].is_finite() && sc1[1].is_finite());
        let gen = zh.generate("你好", "women", 2, 3).unwrap();
        assert!(!gen.is_empty());
        let pl = zh.plain("你好", &s(&["我们", "今天"])).unwrap();
        assert_eq!(pl.len(), 2);
        assert!(pl[0].is_finite());
        let sc2 = zh.score("你好", "women", &s(&["我们", "今天"])).unwrap();
        assert!((sc1[0] - sc2[0]).abs() < 1e-4 && (sc1[1] - sc2[1]).abs() < 1e-4);
        let nw = zh.next_words("你好", 3).unwrap();
        assert!(!nw.is_empty() && nw.len() <= 3);

        // Stale cancellation
        zh.set_stale_check(|| true);
        assert!(zh.generate("你好", "women", 2, 3).unwrap().is_empty());
        assert!(zh.next_words("你好", 3).unwrap().is_empty());
        zh.clear_stale_check();

        // trim() preserves cached trunk
        zh.trim();
        let sc3 = zh.score("你好", "women", &s(&["我们", "今天"])).unwrap();
        assert!((sc1[0] - sc3[0]).abs() < 1e-4);
    }

    // JA wrapper with APK offset/length
    {
        let mut ja = JaLm::open(&zh_apk, 2, false, apk_offset, zh_bytes.len() as i64).unwrap();
        ja.prime("東京").unwrap();
        let sc = ja.score("東京", "あい", &s(&["あい", "東京"])).unwrap();
        let sc_fast = ja
            .score_fast("東京", "あい", &s(&["あい", "東京"]))
            .unwrap();
        assert_eq!(sc.len(), 2);
        assert_eq!(sc_fast.len(), 2);
        assert!(((sc[0] - sc[1]) - (sc_fast[0] - sc_fast[1])).abs() < 1e-4);
        let gen = ja.generate("東京", "あい", 2, 3).unwrap();
        assert!(!gen.is_empty());
        let pl = ja.plain("東京", &s(&["あい"])).unwrap();
        assert_eq!(pl.len(), 1);
        assert!(pl[0].is_finite());
        let nw = ja.next_words("東京", 3).unwrap();
        assert!(!nw.is_empty());
        let nwf = ja
            .next_words_fast("東京", &s(&["あい", "東京"]), 3)
            .unwrap();
        assert!(!nwf.is_empty());

        ja.set_stale_check(|| true);
        assert!(ja.generate("東京", "あい", 2, 3).unwrap().is_empty());
        assert!(ja.next_words("東京", 3).unwrap().is_empty());
        ja.clear_stale_check();
        ja.trim();
    }

    // EN BPE wrapper
    {
        let mut en = EnglishLm::open(&en_file, 2, false, 0, 0).unwrap();
        let sc = en
            .score(
                "hello",
                "helo",
                &s(&["hello", "world", "helo"]),
                false,
                None,
                false,
                None,
                None,
            )
            .unwrap();
        assert_eq!(sc.len(), 3);
        assert!(sc.iter().all(|v| v.is_finite()));
        let ic = en.score_in_context("hello", &s(&["world", "the"])).unwrap();
        assert_eq!(ic.len(), 2);
        assert!(ic.iter().all(|v| v.is_finite()));
        let nw = en.next_words("hello", 3).unwrap();
        assert!(!nw.is_empty());
        let ranked = rank(
            &mut en,
            "hello",
            "helo",
            &[Candidate::new("hello", 1.0), Candidate::new("world", 0.5)],
            false,
            false,
        )
        .unwrap();
        assert!(!ranked.committed.is_empty());
        en.trim();
    }

    let _ = fs::remove_file(&zh_apk);
    let _ = fs::remove_file(&en_file);
}

#[test]
fn test_deep_context_window_normalization_and_arena() {
    let cjk_bytes = make_synthetic_sblm(false, true, true, true, 303, 512);
    let en_bytes = make_synthetic_sblm(true, true, true, true, 404, 512);
    let cjk_file = temp_path("deep_cjk.sblm");
    let en_file = temp_path("deep_en.sblm");
    fs::write(&cjk_file, &cjk_bytes).unwrap();
    fs::write(&en_file, &en_bytes).unwrap();

    // 1. ZH
    {
        let mut zh = ZhLm::open(&cjk_file, 2, false, 0, 0).unwrap();
        assert_eq!(zh.session().max_cells(), 768);

        assert_eq!(zh.window("你好\n我们"), "你好。我们");
        assert_eq!(zh.window("你好\r\n\r\n我们"), "你好。我们");
        assert_eq!(zh.window("你好\n   \n我们"), "你好。我们");
        assert_eq!(zh.window("你好。\n我们"), "你好。我们");
        assert_eq!(zh.window("你好！\n我们"), "你好！我们");
        assert_eq!(zh.window("你好？\n我们"), "你好？我们");
        assert_eq!(zh.window("你好，\n我们"), "你好，我们");
        assert_eq!(zh.window("你好…\n我们"), "你好…我们");
        assert_eq!(zh.window("你好!\n我们"), "你好!我们");
        assert_eq!(zh.window("你好\n\r\n"), "你好。");
        assert_eq!(zh.window("\n\n你好\n"), "你好。");
        assert_eq!(zh.window("你好   \n"), "你好。");
        assert_eq!(zh.window("你好。\n"), "你好。");
        assert_eq!(zh.window("你好！\r\n"), "你好！");
        assert!(zh.window("\n\r\n").is_empty());

        let pool = ["你", "好", "我", "们", "今", "天", "中", "国"];
        let mut ctx = String::new();
        for i in 0..80 {
            ctx.push_str(pool[i % 8]);
        }
        zh.prime(&ctx).unwrap();
        for step in 0..5 {
            ctx.push_str(pool[(80 + step) % 8]);
            zh.profile = Default::default();
            zh.prime(&ctx).unwrap();
            assert_eq!(zh.profile.tokens, 1);
        }
        while ctx.chars().count() < 256 {
            let idx = ctx.chars().count() % 8;
            ctx.push_str(pool[idx]);
        }
        zh.prime(&ctx).unwrap();
        assert_eq!(zh.window(&ctx).chars().count(), 256);
        ctx.push('你');
        zh.prime(&ctx).unwrap();
        assert_eq!(zh.window(&ctx).chars().count(), 128);
        for step in 0..5 {
            ctx.push_str(pool[step % 8]);
            zh.profile = Default::default();
            zh.prime(&ctx).unwrap();
            assert_eq!(zh.profile.tokens, 1);
            assert_eq!(zh.window(&ctx).chars().count(), 129 + step);
        }

        let mut ctx256 = String::new();
        for i in 0..256 {
            ctx256.push_str(pool[i % 8]);
        }
        let mut big_texts = Vec::new();
        for t in 0..6 {
            let mut st = String::new();
            for c in 0..40 {
                st.push_str(pool[(t * 3 + c) % 8]);
            }
            big_texts.push(st);
        }
        zh.prime(&ctx256).unwrap();
        let long_typed = "womenjintianzhongguonihaowomenji";
        let sc_before = zh.score(&ctx256, long_typed, &big_texts).unwrap();
        assert_eq!(sc_before.len(), 6);
        assert!(sc_before[0].is_finite() && sc_before[5].is_finite());
        let gen = zh.generate(&ctx256, long_typed, 4, 8).unwrap();
        assert!(!gen.is_empty());
        let pl = zh.plain(&ctx256, &s(&["我们", "今天"])).unwrap();
        assert_eq!(pl.len(), 2);
        assert!(pl[0].is_finite());
        let sc_after = zh.score(&ctx256, long_typed, &big_texts).unwrap();
        assert!((sc_before[0] - sc_after[0]).abs() < 1e-4);

        // Oversized candidate
        let mut oversized = String::new();
        for c in 0..205 {
            oversized.push_str(pool[c % 8]);
        }
        let max_typed = "a".repeat(64);
        let sc_alone = zh.score(&ctx256, &max_typed, &s(&["我们"])).unwrap();
        let sc_mixed = zh
            .score(&ctx256, &max_typed, &[oversized, "我们".into()])
            .unwrap();
        assert_eq!(sc_mixed.len(), 2);
        assert!(sc_mixed[0].is_infinite() && sc_mixed[0] < 0.0);
        assert!(sc_mixed[1].is_finite() && (sc_mixed[1] - sc_alone[0]).abs() < 1e-4);

        // set_context_budget clamping
        let mut ctx450 = String::new();
        for i in 0..450 {
            ctx450.push_str(pool[i % 8]);
        }
        zh.set_context_budget(100, 9999);
        assert!(zh.window(&ctx450).chars().count() <= 383);

        // Emoji whole-UTF-8-char clamping
        zh.set_context_budget(128, 256);
        let emojis = "😀".repeat(110);
        zh.prime(&emojis).unwrap();
        assert_eq!(zh.session().used_cells(), 1 + 95 * 4);

        zh.set_context_budget(32, 64);
        assert_eq!(zh.window(&ctx256).chars().count(), 32);
        zh.set_context_budget(80, 40);
        assert_eq!(zh.window(&ctx256).chars().count(), 40);
        zh.set_context_budget(0, 0);
        assert!(zh.window(&ctx256).is_empty());
    }

    // 2. JA
    {
        let mut ja = JaLm::open(&cjk_file, 2, false, 0, 0).unwrap();
        assert_eq!(ja.session().max_cells(), 768);
        assert_eq!(ja.window("東京\nあい"), "東京。あい");
        assert_eq!(ja.window("東京。\nあい"), "東京。あい");
        assert_eq!(ja.window("東京！\r\nあい\n"), "東京！あい。");
        assert_eq!(ja.window("東京！\n"), "東京！");

        let jpool = ["東", "京", "あ", "い", "は", "が", "の", "を"];
        let mut ctx = String::new();
        for i in 0..256 {
            ctx.push_str(jpool[i % 8]);
        }
        ja.prime(&ctx).unwrap();
        assert_eq!(ja.window(&ctx).chars().count(), 256);
        ctx.push('東');
        ja.prime(&ctx).unwrap();
        assert_eq!(ja.window(&ctx).chars().count(), 128);
        ctx.push('京');
        ja.profile = Default::default();
        ja.prime(&ctx).unwrap();
        assert_eq!(ja.profile.tokens, 1);
        assert_eq!(ja.window(&ctx).chars().count(), 129);

        let mut ctx256 = String::new();
        for i in 0..256 {
            ctx256.push_str(jpool[i % 8]);
        }
        let mut big_texts = Vec::new();
        for t in 0..6 {
            let mut st = String::new();
            for c in 0..40 {
                st.push_str(jpool[(t * 3 + c) % 8]);
            }
            big_texts.push(st);
        }
        let sc = ja.score(&ctx256, "あいあいあいあい", &big_texts).unwrap();
        assert_eq!(sc.len(), 6);
        assert!(sc[0].is_finite() && sc[5].is_finite());
        assert!(!ja
            .generate(&ctx256, "あいあいあいあい", 4, 8)
            .unwrap()
            .is_empty());
        let pl = ja.plain(&ctx256, &s(&["東京", "あい"])).unwrap();
        assert_eq!(pl.len(), 2);
        assert!(pl[0].is_finite());

        let mut oversized = String::new();
        for c in 0..205 {
            oversized.push_str(jpool[c % 8]);
        }
        let max_typed = "a".repeat(64);
        let sc_alone = ja.score(&ctx256, &max_typed, &s(&["東京"])).unwrap();
        let sc_mixed = ja
            .score(&ctx256, &max_typed, &[oversized.clone(), "東京".into()])
            .unwrap();
        let sf_mixed = ja
            .score_fast(&ctx256, &max_typed, &[oversized, "東京".into()])
            .unwrap();
        assert!(sc_mixed[0].is_infinite() && sc_mixed[0] < 0.0);
        assert!((sc_mixed[1] - sc_alone[0]).abs() < 1e-4);
        assert!(sf_mixed[0].is_infinite() && sf_mixed[0] < 0.0);
        assert!((sf_mixed[1] - sc_alone[0]).abs() < 1e-4);

        let emojis = "😀".repeat(110);
        ja.prime(&emojis).unwrap();
        assert_eq!(ja.session().used_cells(), 1 + 95 * 4);
        ja.set_context_budget(100, 9999);
        let mut ctx450 = String::new();
        for i in 0..450 {
            ctx450.push_str(jpool[i % 8]);
        }
        assert!(ja.window(&ctx450).chars().count() <= 383);
    }

    // 3. EN
    {
        let mut en = EnglishLm::open(&en_file, 2, false, 0, 0).unwrap();
        assert_eq!(en.session().max_cells(), 768);

        assert_eq!(en.window("hello\nworld"), "hello. world");
        assert_eq!(en.window("hello\r\n\r\nworld"), "hello. world");
        assert_eq!(en.window("hello \n world"), "hello. world");
        assert_eq!(en.window("hello.\nworld"), "hello. world");
        assert_eq!(en.window("hello?\nworld"), "hello? world");
        assert_eq!(en.window("Hi,\nworld"), "Hi, world");
        assert_eq!(en.window("hello\n"), "hello.");
        assert_eq!(en.window("hello.\n"), "hello.");
        assert_eq!(en.window("\nhello"), "hello");

        en.set_context_budget(5, 5);
        assert_eq!(en.window("x hello"), "hello");
        assert_eq!(en.window("x helloo"), "");
        en.set_context_budget(450, 900);

        let mut ps_newline = PieceScores::default();
        let mut ps_midline = PieceScores::default();
        let _ = en
            .score(
                "hello\n",
                "world",
                &s(&["world"]),
                false,
                None,
                false,
                None,
                Some(&mut ps_newline),
            )
            .unwrap();
        let _ = en
            .score(
                "hello\nworld ",
                "the",
                &s(&["the"]),
                false,
                None,
                false,
                None,
                Some(&mut ps_midline),
            )
            .unwrap();
        let cap_world_tok = en.raw_model().tokenizer().find_piece("\u{2581}World");
        let low_the_tok = en.raw_model().tokenizer().find_piece("\u{2581}the");
        assert_eq!(ps_newline.pieces[0][0], cap_world_tok);
        assert_eq!(ps_midline.pieces[0][0], low_the_tok);

        let mut prose = String::new();
        while prose.len() < 1200 {
            prose.push_str("hello world the ");
        }
        let w0 = en.window(&prose);
        assert!(w0.len() >= 450 && w0.len() <= 900);
        let _ = en.next_words(&prose, 3).unwrap();
        let w1 = en.window(&format!("{prose}hello world"));
        assert_eq!(w1, format!("{w0} hello world"));

        en.set_context_budget(150, 300);
        let w_small = en.window(&prose);
        assert!(w_small.len() >= 150 && w_small.len() <= 300);

        en.set_context_budget(450, 900);
        let adv = "a ".repeat(450);
        let mut ps_adv = PieceScores::default();
        let sc_adv = en
            .score(
                &adv,
                "hello",
                &s(&["hello", "world"]),
                false,
                None,
                false,
                None,
                Some(&mut ps_adv),
            )
            .unwrap();
        assert_eq!(sc_adv.len(), 2);
        assert!(sc_adv[0].is_finite());
        assert!(ps_adv.prompt.len() <= 512 - 96 + 7);

        let huge_typed = "a".repeat(120);
        let huge_cand = "q".repeat(250);
        let sc_huge = en
            .score(
                &adv,
                &huge_typed,
                &[huge_cand.clone(), "hello".into(), "world".into()],
                false,
                None,
                false,
                None,
                None,
            )
            .unwrap();
        assert_eq!(sc_huge.len(), 3);
        assert!(sc_huge[0].is_infinite() && sc_huge[0] < 0.0);
        assert!(sc_huge[1].is_finite() && sc_huge[2].is_finite());
        let ic_huge = en
            .score_in_context(&adv, &[huge_cand, "hello".into()])
            .unwrap();
        assert_eq!(ic_huge.len(), 2);
        assert!(ic_huge[0].is_infinite() && ic_huge[0] < 0.0);
        assert!(ic_huge[1].is_finite());
    }

    let _ = fs::remove_file(&cjk_file);
    let _ = fs::remove_file(&en_file);
}

// ============================================================================
// Japanese LM integration suite (runs on real `japanese.sblm`)
// ============================================================================

#[test]
fn test_real_japanese_lm_suite() {
    let model_path = repo_model_path("japanese.sblm");
    assert!(model_path.exists(), "missing {}", model_path.display());
    let mut model = JaLm::open(&model_path, 2, false, 0, 0).expect("load japanese.sblm");

    let chars = "私達今日午後公園散歩一緒晩飯映画会話帰宅休息睡眠明朝起床仕事勉強読書筆記運動水泳歌唱音楽\
                 あいうえおかきくけこさしすせそたちつてとアイウエオカキクケコサシスセソタチツテトコーヒー日々";
    let cps: Vec<String> = chars.chars().map(|c| c.to_string()).collect();
    let mut texts: Vec<String> = Vec::new();
    for t in 0..6 {
        let mut text = String::new();
        for c in 0..40 {
            text.push_str(&cps[(t * 7 + c) % cps.len()]);
        }
        texts.push(text);
    }
    let context = "今日はいい天気ですね。";
    let typed = "わたしはまいにちにほんごをべんきょう";

    // 1. Multi-batch tree of 240 nodes scores as its texts alone
    model.prime(context).unwrap();
    model.profile = Default::default();
    let together = model.score(context, typed, &texts).unwrap();
    assert!(model.profile.decodes >= 1 && model.profile.tokens >= 260);
    for (t, text) in texts.iter().enumerate() {
        let alone = model
            .score(context, typed, std::slice::from_ref(text))
            .unwrap()[0];
        assert!(
            (together[t] - alone).abs() < 2.0f32.max(0.01 * alone.abs()),
            "text {t}: {} in tree vs {alone} alone",
            together[t]
        );
    }

    // 2. 7th text over TREE_MAX scores -inf while earlier texts stay intact
    let mut reversed = String::new();
    for c in (0..40).rev() {
        reversed.push_str(&cps[(c * 3 + 1) % cps.len()]);
    }
    texts.push(reversed);
    let over = model.score(context, typed, &texts).unwrap();
    assert!(over.last().unwrap().is_infinite() && (over[0] - together[0]).abs() < 1.0);

    // 3. plain() beside score()'s example changes neither
    let short_cands = s(&["私", "渡し", "わたし"]);
    model.prime(context).unwrap();
    let fresh = model.plain(context, &short_cands).unwrap();
    let _ = model.score(context, typed, &short_cands).unwrap();
    let before = model.score(context, typed, &short_cands).unwrap();
    let aside = model.plain(context, &short_cands).unwrap();
    let after = model.score(context, typed, &short_cands).unwrap();
    for t in 0..short_cands.len() {
        assert!((fresh[t] - aside[t]).abs() < 0.1);
        assert!((before[t] - after[t]).abs() < 0.1);
    }

    // 4. generate() returns valid Japanese candidates and releases beam branches
    let gen = model.generate("日本語を", "べんきょう", 4, 8).unwrap();
    assert!(!gen.is_empty());
    for g in &gen {
        assert!(all_japanese_chars(&g.text) && g.log_prob.is_finite());
    }
    let rescored = model
        .score("日本語を", "べんきょう", &[gen[0].text.clone()])
        .unwrap()[0];
    assert!((rescored - gen[0].log_prob).abs() <= 0.25);
    for _ in 0..8 {
        let again = model.generate("日本語を", "べんきょう", 4, 8).unwrap();
        assert!(!again.is_empty() && again[0].text == gen[0].text);
    }

    // 5. next_words() returns valid Japanese words, caches empty context, handles n=0
    assert!(model.next_words("今日は", 0).unwrap().is_empty());
    let nxt = model.next_words("お世話になっており", 5).unwrap();
    let empty1 = model.next_words("", 5).unwrap();
    let empty2 = model.next_words("", 5).unwrap();
    assert!(!nxt.is_empty() && !empty1.is_empty() && empty1 == empty2);
    for w in &nxt {
        assert!(all_japanese_chars(&w.text) && w.log_prob.is_finite());
    }

    // 6. score_fast() preserves relative score differences on shared-prefix candidates
    let shared_pref = s(&["食事料を調整", "食事量を調整", "食事領を調整"]);
    let sc_ctx = "食べすぎた日は翌日の";
    let sc_typed = "しょくじりょうをちょうせい";
    let s_full = model.score(sc_ctx, sc_typed, &shared_pref).unwrap();
    let s_fast = model.score_fast(sc_ctx, sc_typed, &shared_pref).unwrap();
    let delta0 = s_full[0] - s_fast[0];
    for i in 0..shared_pref.len() {
        assert!(s_fast[i].is_finite() && ((s_full[i] - s_fast[i]) - delta0).abs() <= 0.05);
    }

    // 7. KV-cache interleaving across score_fast/score/generate/plain/next_words_fast
    let c1 = "川に";
    let t1 = "はし";
    let b1 = s(&["橋", "箸", "端"]);
    let ref_score = model.score(c1, t1, &b1).unwrap();
    let ref_gen = model.generate(c1, t1, 2, 6).unwrap();
    let _ = model
        .score_fast("音楽を", "きく", &s(&["聴く", "聞く", "効く"]))
        .unwrap();
    let _ = model
        .next_words_fast("今日は", &s(&["天気", "休み", "仕事"]), 3)
        .unwrap();
    let _ = model.plain("川に", &s(&["橋", "箸"])).unwrap();
    let after_fast = model.score_fast(c1, t1, &b1).unwrap();
    let after_score = model.score(c1, t1, &b1).unwrap();
    let after_gen = model.generate(c1, t1, 2, 6).unwrap();
    assert_eq!(ref_gen[0].text, after_gen[0].text);
    for i in 0..b1.len() {
        assert!((ref_score[i] - after_score[i]).abs() <= 0.05);
        assert!(((ref_score[i] - after_fast[i]) - (ref_score[0] - after_fast[0])).abs() <= 0.05);
    }

    // 8. next_words_fast() ranks candidates cleanly without dangling fragments
    assert!(model
        .next_words_fast("今日は", &s(&["天気", "雨"]), 0)
        .unwrap()
        .is_empty());
    let nw = model
        .next_words_fast("お世話になっており", &s(&["ます", "ました", "ません"]), 5)
        .unwrap();
    assert!(!nw.is_empty() && nw.len() <= 5 && nw[0].text == "ます");
    for w in &nw {
        assert!(all_japanese_chars(&w.text) && w.log_prob.is_finite());
        assert!(w.text != "ど" && w.text != "忘");
    }

    // 9. Multi-line normalization (matching current cjk_context.h)
    assert_eq!(
        model.window("今日はいい天気\n散歩しよう"),
        "今日はいい天気。散歩しよう"
    );
    assert_eq!(
        model.window("今日はいい天気。\n散歩しよう"),
        "今日はいい天気。散歩しよう"
    );
    assert_eq!(
        model.window("今日はいい天気！\r\n\r\n散歩しよう\n"),
        "今日はいい天気！散歩しよう。"
    );
    assert_eq!(model.window("今日はいい天気\n"), "今日はいい天気。");

    // 10. Hysteresis context windowing
    let mut long_ctx = String::new();
    for i in 0..80 {
        long_ctx.push_str(&cps[i % cps.len()]);
    }
    model.prime(&long_ctx).unwrap();
    for step in 0..5 {
        long_ctx.push_str(&cps[(80 + step) % cps.len()]);
        model.profile = Default::default();
        model.prime(&long_ctx).unwrap();
        assert!(model.profile.tokens <= 2);
    }
    while long_ctx.chars().count() < 256 {
        let idx = long_ctx.chars().count() % cps.len();
        long_ctx.push_str(&cps[idx]);
    }
    model.prime(&long_ctx).unwrap();
    long_ctx.push_str(&cps[0]);
    model.prime(&long_ctx).unwrap();
    assert_eq!(model.window(&long_ctx).chars().count(), 128);
    long_ctx.push_str(&cps[1]);
    model.profile = Default::default();
    model.prime(&long_ctx).unwrap();
    assert!(model.profile.tokens <= 2 && model.window(&long_ctx).chars().count() == 129);

    // 11. 768-cell arena stress on real model
    let mut ctx256 = String::new();
    for i in 0..256 {
        ctx256.push_str(&cps[i % cps.len()]);
    }
    model.prime(&ctx256).unwrap();
    let sc = model.score(&ctx256, typed, &texts[..6]).unwrap();
    let gen256 = model.generate(&ctx256, typed, 4, 8).unwrap();
    let pl256 = model.plain(&ctx256, &short_cands).unwrap();
    assert_eq!(model.session().max_cells(), 768);
    assert!(sc[0].is_finite() && sc[5].is_finite() && !gen256.is_empty() && pl256[0].is_finite());
}

#[test]
fn test_real_models_simd_vs_scalar_and_rankings() {
    // Verify real chinese.sblm, japanese.sblm, and english.sblm load, achieve SIMD vs scalar parity,
    // and produce sensible top-1 contextual rankings.
    for file in ["chinese.sblm", "japanese.sblm", "english.sblm"] {
        let path = repo_model_path(file);
        assert!(path.exists(), "missing {}", path.display());
        let model = Arc::new(Model::from_file(&path, 0, 0).expect("load real model"));
        let bos = model.tokenizer().bos_id().max(0);
        let ids = [bos, 10, 20, 30, 40];

        let run_with = |ops: &'static KernelOps| -> Vec<f32> {
            let mut sess = Session::new(Arc::clone(&model), 2, false, 64, Some(ops));
            let mut batch = Vec::new();
            let mut parent = -1;
            for (i, &t) in ids.iter().enumerate() {
                parent = sess.alloc_cell(t, parent);
                batch.push(BatchItem {
                    cell: parent,
                    need_logits: i + 1 == ids.len(),
                });
            }
            let mut out = Vec::new();
            assert_eq!(sess.eval_batch(&batch, &mut out), 1);
            out
        };

        let l_sc = run_with(scalar_kernels());
        let l_hw = run_with(detect_kernels());
        let max_diff = l_sc
            .iter()
            .zip(&l_hw)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        // 16-layer Q4/Q8 models have ~0.10-0.16 max logit drift between FMA SIMD and non-FMA scalar
        // (matching C++ scalar vs AVX2: 0.105 / 0.137 / 0.153); argmax must match identically.
        assert!(
            max_diff < 0.25,
            "{file}: scalar vs SIMD max diff = {max_diff}"
        );
        let argmax = |v: &[f32]| -> usize {
            v.iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .unwrap()
                .0
        };
        assert_eq!(
            argmax(&l_sc),
            argmax(&l_hw),
            "{file}: scalar vs SIMD argmax mismatch"
        );
    }

    // Cross-language C++ vs Rust parity on chinese.sblm, japanese.sblm, english.sblm.
    // Bit-exact x86_64 reference scores are enforced strictly on Linux/glibc (matching C++ libm `expf`).
    // Other x86_64 platforms (e.g. Windows MSVC/UCRT where `f32::exp()` differs in the last bit in
    // `silu`/softmax) use a 0.1 tolerance, and non-x86_64 architectures (e.g. aarch64 where Rust does
    // not auto-contract FMA identically to Clang) use 0.5 while enforcing top-1/ordering checks.
    #[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
    let score_tol = 1e-4f32;
    #[cfg(all(
        target_arch = "x86_64",
        not(all(target_os = "linux", target_env = "gnu"))
    ))]
    let score_tol = 0.1f32;
    #[cfg(not(target_arch = "x86_64"))]
    let score_tol = 0.5f32;

    let assert_close = |label: &str, got: &[f32], want: &[f32], tol: f32| {
        assert_eq!(got.len(), want.len(), "{label}: length mismatch");
        for (i, (&g, &w)) in got.iter().zip(want).enumerate() {
            assert!(
                (g - w).abs() <= tol,
                "{label}[{i}]: Rust={g:.6} vs ref={w:.6} (diff={:.6}, tol={tol})",
                (g - w).abs()
            );
        }
    };

    // 1. Real Chinese model parity
    {
        let mut zh = ZhLm::open(repo_model_path("chinese.sblm"), 2, false, 0, 0).unwrap();
        let sc1 = zh
            .score("今天天气", "henhao", &s(&["很好", "狠好", "恨好"]))
            .unwrap();
        assert_close(
            "zh.score(1)",
            &sc1,
            &[-0.005276, -13.215444, -18.545532],
            score_tol,
        );
        assert!(sc1[0] > sc1[1] && sc1[1] > sc1[2]);
        let sc2 = zh
            .score("你好", "women", &s(&["我们", "我门", "沃门"]))
            .unwrap();
        assert_close(
            "zh.score(2)",
            &sc2,
            &[-0.007915, -11.651546, -12.375957],
            score_tol,
        );
        assert!(sc2[0] > sc2[1] && sc2[0] > sc2[2]);
        let pl = zh.plain("今天天气", &s(&["很好", "狠好", "恨好"])).unwrap();
        assert_close(
            "zh.plain",
            &pl,
            &[-3.072095, -20.326118, -30.518484],
            score_tol,
        );
        assert!(pl[0] > pl[1] && pl[1] > pl[2]);
        let gen = zh.generate("今天天气", "henhao", 4, 4).unwrap();
        let want_gen = [
            ("很好", -0.005276f32),
            ("真好", -5.639322),
            ("很好啊", -6.8817),
            ("甚好", -8.809658),
        ];
        assert_eq!(gen.len(), want_gen.len());
        assert_eq!(gen[0].text, want_gen[0].0);
        #[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
        for (i, (g, &(wt, wl))) in gen.iter().zip(&want_gen).enumerate() {
            assert_eq!(g.text, wt, "zh.generate[{i}] text mismatch");
            assert!(
                (g.log_prob - wl).abs() <= 1e-4,
                "zh.generate[{i}] lp {} vs {wl}",
                g.log_prob
            );
        }
        #[cfg(not(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu")))]
        assert!((gen[0].log_prob - want_gen[0].1).abs() <= score_tol);

        let nw = zh.next_words("今天天气", 5).unwrap();
        let want_nw = [
            ("不错", -1.262941f32),
            ("好", -1.950573),
            ("真", -2.018997),
            ("很", -2.695932),
            ("挺", -3.167184),
        ];
        assert_eq!(nw.len(), want_nw.len());
        assert_eq!(nw[0].text, want_nw[0].0);
        #[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
        for (i, (w, &(wt, wl))) in nw.iter().zip(&want_nw).enumerate() {
            assert_eq!(w.text, wt, "zh.next_words[{i}] text mismatch");
            assert!(
                (w.log_prob - wl).abs() <= 1e-4,
                "zh.next_words[{i}] lp {} vs {wl}",
                w.log_prob
            );
        }
        #[cfg(not(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu")))]
        assert!((nw[0].log_prob - want_nw[0].1).abs() <= score_tol);
    }

    // 2. Real Japanese model parity
    {
        let mut ja = JaLm::open(repo_model_path("japanese.sblm"), 2, false, 0, 0).unwrap();
        let sc = ja.score("川に", "はし", &s(&["橋", "箸", "端"])).unwrap();
        assert_close(
            "ja.score",
            &sc,
            &[-0.127339, -10.732092, -5.564122],
            score_tol,
        );
        assert!(sc[0] > sc[2] && sc[2] > sc[1]);
        let sf = ja
            .score_fast("川に", "はし", &s(&["橋", "箸", "端"]))
            .unwrap();
        assert_close(
            "ja.score_fast",
            &sf,
            &[-0.127339, -10.732092, -5.564122],
            score_tol,
        );
        let pl = ja.plain("川に", &s(&["橋", "箸", "端"])).unwrap();
        assert_close(
            "ja.plain",
            &pl,
            &[-5.812685, -13.018755, -8.180531],
            score_tol,
        );
        assert!(pl[0] > pl[2] && pl[2] > pl[1]);
        let gen = ja.generate("音楽を", "きく", 4, 8).unwrap();
        let want_gen = [
            ("聴く", -0.283041f32),
            ("聞く", -1.590801),
            ("聴くこと", -5.416274),
            ("きく", -5.446354),
        ];
        assert_eq!(gen.len(), want_gen.len());
        assert_eq!(gen[0].text, want_gen[0].0);
        assert_eq!(gen[1].text, want_gen[1].0);
        #[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
        for (i, (g, &(wt, wl))) in gen.iter().zip(&want_gen).enumerate() {
            assert_eq!(g.text, wt, "ja.generate[{i}] text mismatch");
            assert!(
                (g.log_prob - wl).abs() <= 1e-4,
                "ja.generate[{i}] lp {} vs {wl}",
                g.log_prob
            );
        }
        #[cfg(not(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu")))]
        {
            assert!((gen[0].log_prob - want_gen[0].1).abs() <= score_tol);
            assert!((gen[1].log_prob - want_gen[1].1).abs() <= score_tol);
            // Ranks 2 and 3 ("聴くこと" -5.416 vs "きく" -5.446) are a ~0.03 near-tie on Linux x86_64.
            assert!(gen[2].text == "聴くこと" || gen[2].text == "きく");
        }
        let nw = ja.next_words("お世話になっており", 5).unwrap();
        let want_nw = [
            ("ます", -1.602184f32),
            ("まし", -2.212121),
            ("お", -5.986053),
            ("大変", -6.647494),
            ("ま", -7.073935),
        ];
        assert_eq!(nw.len(), want_nw.len());
        assert_eq!(nw[0].text, want_nw[0].0);
        #[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
        for (i, (w, &(wt, wl))) in nw.iter().zip(&want_nw).enumerate() {
            assert_eq!(w.text, wt, "ja.next_words[{i}] text mismatch");
            assert!(
                (w.log_prob - wl).abs() <= 1e-4,
                "ja.next_words[{i}] lp {} vs {wl}",
                w.log_prob
            );
        }
        #[cfg(not(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu")))]
        assert!((nw[0].log_prob - want_nw[0].1).abs() <= score_tol);

        let nwf = ja
            .next_words_fast("お世話になっており", &s(&["ます", "ました", "ません"]), 5)
            .unwrap();
        let want_nwf = [
            ("ます", 8.657358f32),
            ("ました", 8.553386),
            ("ません", 8.492566),
            ("よ", 2.963599),
            ("か", 2.253562),
        ];
        assert_eq!(nwf.len(), want_nwf.len());
        assert_eq!(nwf[0].text, want_nwf[0].0);
        #[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
        for (i, (w, &(wt, wl))) in nwf.iter().zip(&want_nwf).enumerate() {
            assert_eq!(w.text, wt, "ja.next_words_fast[{i}] text mismatch");
            assert!(
                (w.log_prob - wl).abs() <= 1e-4,
                "ja.next_words_fast[{i}] lp {} vs {wl}",
                w.log_prob
            );
        }
        #[cfg(not(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu")))]
        assert!((nwf[0].log_prob - want_nwf[0].1).abs() <= score_tol);
    }

    // 3. Real English model parity
    {
        let mut en = EnglishLm::open(repo_model_path("english.sblm"), 2, false, 0, 0).unwrap();
        let sc = en
            .score(
                "I am going to the ",
                "stote",
                &s(&["store", "state", "stove", "stote"]),
                false,
                None,
                false,
                None,
                None,
            )
            .unwrap();
        assert_close(
            "en.score",
            &sc,
            &[-0.045478, -3.20413, -14.325842, -12.110591],
            score_tol,
        );
        assert!(sc[0] > sc[1] && sc[1] > sc[3] && sc[3] > sc[2]);
        let ic = en
            .score_in_context("I am going to the ", &s(&["store", "park", "beach"]))
            .unwrap();
        assert_close(
            "en.score_in_context",
            &ic,
            &[-3.390995, -3.93662, -2.70993],
            score_tol,
        );
        let nw = en.next_words("Thank you very ", 5).unwrap();
        let want_nw = [
            ("much", -0.000737f32),
            ("highly", -9.743616),
            ("little", -9.782454),
            ("very", -10.349752),
            ("often", -10.984496),
        ];
        assert_eq!(nw.len(), want_nw.len());
        assert_eq!(nw[0].word, want_nw[0].0);
        #[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
        for (i, (w, &(wt, wl))) in nw.iter().zip(&want_nw).enumerate() {
            assert_eq!(w.word, wt, "en.next_words[{i}] word mismatch");
            assert!(
                (w.log_prob - wl).abs() <= 1e-4,
                "en.next_words[{i}] lp {} vs {wl}",
                w.log_prob
            );
        }
        #[cfg(not(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu")))]
        assert!((nw[0].log_prob - want_nw[0].1).abs() <= score_tol);

        let rk = rank(
            &mut en,
            "I am going to the ",
            "stote",
            &[
                Candidate::new("store", 1.0),
                Candidate::new("state", 0.5),
                Candidate::new("stove", 0.4),
            ],
            false,
            false,
        )
        .unwrap();
        assert_eq!(rk.committed, "store");
        assert_eq!(rk.strip, s(&["store", "state", "stove"]));

        let rk_c1 = rank(
            &mut en,
            "I ",
            "dont",
            &[Candidate::new("don't", 0.9), Candidate::new("dint", 0.2)],
            false,
            false,
        )
        .unwrap();
        assert_eq!(rk_c1.committed, "don't");
        assert_eq!(rk_c1.strip, s(&["don't", "dint"]));

        let rk_c2 = rank(
            &mut en,
            "He ",
            "cant",
            &[Candidate::new("can't", 0.9), Candidate::new("cant", 1.0)],
            true,
            false,
        )
        .unwrap();
        assert_eq!(rk_c2.committed, "can't");
        assert_eq!(rk_c2.strip, s(&["can't"]));
    }

    // 4. Optional raw float32 logit binary parity against C++ dump (when SBLM_CPP_LOGITS_DIR is set)
}

#[test]
fn test_cpp_binary_logits_parity() {
    let Ok(dir) = std::env::var("SBLM_CPP_LOGITS_DIR") else {
        eprintln!("[SKIP] SBLM_CPP_LOGITS_DIR not set; skipping C++ binary logits parity");
        return;
    };
    for name in ["chinese", "japanese", "english"] {
        let model_path = repo_model_path(&format!("{name}.sblm"));
        let bin_path = Path::new(&dir).join(format!("cpp_{name}_5tok.bin"));
        let bytes = fs::read(&bin_path).expect("read C++ logits bin");
        let cpp_logits: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect();
        let model = Arc::new(Model::from_file(&model_path, 0, 0).unwrap());
        let bos = model.tokenizer().bos_id().max(0);
        let ids = [bos, 10, 20, 30, 40];
        let mut sess = Session::new(Arc::clone(&model), 2, false, 64, None);
        let mut batch = Vec::new();
        let mut p = -1;
        for &t in &ids {
            p = sess.alloc_cell(t, p);
            batch.push(BatchItem {
                cell: p,
                need_logits: true,
            });
        }
        let mut rs_logits = Vec::new();
        assert_eq!(sess.eval_batch(&batch, &mut rs_logits), 5);
        assert_eq!(rs_logits.len(), cpp_logits.len());
        let max_diff = rs_logits
            .iter()
            .zip(&cpp_logits)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        let exact_matches = rs_logits
            .iter()
            .zip(&cpp_logits)
            .filter(|(a, b)| a.to_bits() == b.to_bits())
            .count();
        let v = model.tokenizer().vocab_size();
        for t in 0..5 {
            let off = t * v;
            let t_diff = rs_logits[off..off + v]
                .iter()
                .zip(&cpp_logits[off..off + v])
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            eprintln!(
                "  {name} tok{t}: max_diff={t_diff:.6e} rs[0..4]={:.6},{:.6},{:.6},{:.6} cpp[0..4]={:.6},{:.6},{:.6},{:.6}",
                rs_logits[off], rs_logits[off + 1], rs_logits[off + 2], rs_logits[off + 3],
                cpp_logits[off], cpp_logits[off + 1], cpp_logits[off + 2], cpp_logits[off + 3],
            );
        }
        eprintln!(
            "[PARITY] {name}.sblm ({}) C++ vs Rust 5-tok logits ({} floats): max_diff = {max_diff:.6e}, bit_exact = {exact_matches}/{}",
            sess.kernels().name(),
            rs_logits.len(),
            rs_logits.len()
        );
        #[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
        assert_eq!(
            exact_matches,
            rs_logits.len(),
            "{name}.sblm C++ vs Rust bit-exact logit mismatch (max_diff={max_diff:.6e})"
        );
        #[cfg(not(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu")))]
        assert!(
            max_diff < 0.1,
            "{name}.sblm C++ vs Rust max logit diff = {max_diff}"
        );
    }
}

#[test]
fn test_mid_batch_cancellation_preserves_kv_cache_bit_exact() {
    let bytes = make_synthetic_sblm(false, true, true, true, 9001, 128);
    let model = Arc::new(Model::from_buffer(bytes).expect("open_buffer"));

    // 1. Session::eval_batch rejects duplicate cells in one batch (prevents parallel KV data races).
    {
        let mut sess = Session::new(Arc::clone(&model), 4, false, 64, None);
        let root = sess.alloc_cell(1, -1);
        let child = sess.alloc_cell(8, root);
        let mut logits = Vec::new();
        assert_eq!(
            sess.eval_batch(
                &[
                    BatchItem {
                        cell: root,
                        need_logits: false,
                    },
                    BatchItem {
                        cell: child,
                        need_logits: false,
                    },
                    BatchItem {
                        cell: child,
                        need_logits: true,
                    },
                ],
                &mut logits,
            ),
            -1
        );
    }

    // 2. Session::eval_batch_with_cancel aborts between layers and before lm_head, and leaves
    //    previously evaluated ancestor cells 100% untouched (bit-exact recovery after freeing).
    {
        let mut sess = Session::new(Arc::clone(&model), 4, false, 64, None);
        let mut ref_sess = Session::new(Arc::clone(&model), 4, false, 64, None);
        let prefix = [1i32, 8, 9, 10];
        let mut p = -1;
        let mut rp = -1;
        let mut pbatch = Vec::new();
        let mut rpbatch = Vec::new();
        for &tok in &prefix {
            p = sess.alloc_cell(tok, p);
            rp = ref_sess.alloc_cell(tok, rp);
            pbatch.push(BatchItem {
                cell: p,
                need_logits: false,
            });
            rpbatch.push(BatchItem {
                cell: rp,
                need_logits: false,
            });
        }
        let mut tmp = Vec::new();
        assert_eq!(sess.eval_batch(&pbatch, &mut tmp), 0);
        assert_eq!(ref_sess.eval_batch(&rpbatch, &mut tmp), 0);
        let prefix_used = sess.used_cells();

        // Cancel on poll #1 (upfront), #2 (between layer 0 and 1), and #3 (before lm_head).
        // Synthetic model has n_layers = 2, so polls are: upfront (1), before layer 1 (2), before lm_head (3).
        for cancel_on_poll in [1usize, 2, 3] {
            let mut branch = Vec::new();
            let mut items = Vec::new();
            let mut parent = p;
            for &tok in &[11i32, 12, 13, 14] {
                let c = sess.alloc_cell(tok, parent);
                branch.push(c);
                items.push(BatchItem {
                    cell: c,
                    need_logits: true,
                });
                parent = c;
            }
            let mut polls = 0usize;
            let mut out = vec![123.0f32; 8];
            let rc = sess.eval_batch_with_cancel(&items, &mut out, || {
                polls += 1;
                polls >= cancel_on_poll
            });
            assert_eq!(rc, EVAL_CANCELLED, "cancel_on_poll={cancel_on_poll}");
            assert_eq!(polls, cancel_on_poll);
            assert!(out.is_empty());
            sess.free_cells(&branch);
            assert_eq!(sess.used_cells(), prefix_used);
        }

        // Now evaluate the branch cleanly and verify bit-exact match with the uncancelled session.
        let mut items = Vec::new();
        let mut ritems = Vec::new();
        let mut parent = p;
        let mut rparent = rp;
        for &tok in &[11i32, 12, 13, 14] {
            let c = sess.alloc_cell(tok, parent);
            let rc = ref_sess.alloc_cell(tok, rparent);
            items.push(BatchItem {
                cell: c,
                need_logits: true,
            });
            ritems.push(BatchItem {
                cell: rc,
                need_logits: true,
            });
            parent = c;
            rparent = rc;
        }
        let mut got = Vec::new();
        let mut want = Vec::new();
        assert_eq!(sess.eval_batch(&items, &mut got), 4);
        assert_eq!(ref_sess.eval_batch(&ritems, &mut want), 4);
        assert_eq!(got.len(), want.len());
        for (i, (&a, &b)) in got.iter().zip(&want).enumerate() {
            assert_eq!(
                a.to_bits(),
                b.to_bits(),
                "session recovery mismatch at [{i}]: {a} vs {b}"
            );
        }
    }

    // 3. ZhLm mid-batch cancellation across prime, score, plain (aside & non-aside), generate,
    //    and next_words: zero leaked cells and bit-exact subsequent results vs fresh ZhLm.
    {
        let mut zh = ZhLm::from_model(Arc::clone(&model), 4, false).unwrap();
        let mut fresh = ZhLm::from_model(Arc::clone(&model), 4, false).unwrap();
        let cands = s(&["我们", "今天", "你好"]);

        // Prime a baseline prefix first.
        zh.prime("你好").unwrap();
        let ref_sc = fresh.score("你好", "women", &cands).unwrap();
        let ref_pl = fresh.plain("你好", &cands).unwrap();
        let ref_gen = fresh.generate("你好", "women", 2, 3).unwrap();
        let ref_nw = fresh.next_words("你好", 3).unwrap();

        // Trigger mid-batch cancellations at poll 1..=6 for every ZhLm operation.
        for trigger in 1usize..=6 {
            // (a) score() mid-layer cancel (hits advance / ensure_letters / decode_example)
            {
                let count = Arc::new(AtomicUsize::new(0));
                let c = Arc::clone(&count);
                zh.set_stale_check(move || c.fetch_add(1, Ordering::Relaxed) + 1 >= trigger);
                let sc = zh.score("你好今天", "women", &cands).unwrap();
                assert_eq!(sc.len(), cands.len());
                if count.load(Ordering::Relaxed) >= trigger {
                    assert!(sc.iter().all(|v| *v == f32::NEG_INFINITY));
                }
                zh.clear_stale_check();
            }

            // (b) plain() mid-layer cancel (non-aside, different context)
            {
                let count = Arc::new(AtomicUsize::new(0));
                let c = Arc::clone(&count);
                zh.set_stale_check(move || c.fetch_add(1, Ordering::Relaxed) + 1 >= trigger);
                let pl = zh.plain("我们", &cands).unwrap();
                assert_eq!(pl.len(), cands.len());
                zh.clear_stale_check();
            }

            // (c) plain() mid-layer cancel on aside branch (warm longer prefix cached first)
            zh.score("你好", "women", &cands).unwrap();
            {
                let count = Arc::new(AtomicUsize::new(0));
                let c = Arc::clone(&count);
                zh.set_stale_check(move || c.fetch_add(1, Ordering::Relaxed) + 1 >= trigger);
                let pl = zh.plain("你好", &cands).unwrap();
                assert_eq!(pl.len(), cands.len());
                zh.clear_stale_check();
            }

            // (d) generate() mid-layer cancel (beam steps)
            {
                let count = Arc::new(AtomicUsize::new(0));
                let c = Arc::clone(&count);
                zh.set_stale_check(move || c.fetch_add(1, Ordering::Relaxed) + 1 >= trigger);
                let gen = zh.generate("你好", "women", 2, 3).unwrap();
                if count.load(Ordering::Relaxed) >= trigger {
                    assert!(gen.is_empty());
                }
                zh.clear_stale_check();
            }

            // (e) next_words() mid-layer cancel
            {
                let count = Arc::new(AtomicUsize::new(0));
                let c = Arc::clone(&count);
                zh.set_stale_check(move || c.fetch_add(1, Ordering::Relaxed) + 1 >= trigger);
                let nw = zh.next_words("今天", 3).unwrap();
                if count.load(Ordering::Relaxed) >= trigger {
                    assert!(nw.is_empty());
                }
                zh.clear_stale_check();
            }
        }

        // Verify bit-exact parity with fresh uncancelled ZhLm across all methods.
        let got_sc = zh.score("你好", "women", &cands).unwrap();
        let got_pl = zh.plain("你好", &cands).unwrap();
        let got_gen = zh.generate("你好", "women", 2, 3).unwrap();
        let got_nw = zh.next_words("你好", 3).unwrap();

        assert_eq!(got_sc.len(), ref_sc.len());
        for (a, b) in got_sc.iter().zip(&ref_sc) {
            assert_eq!(a.to_bits(), b.to_bits(), "zh score mismatch: {a} vs {b}");
        }
        assert_eq!(got_pl.len(), ref_pl.len());
        for (a, b) in got_pl.iter().zip(&ref_pl) {
            assert_eq!(a.to_bits(), b.to_bits(), "zh plain mismatch: {a} vs {b}");
        }
        assert_eq!(got_gen.len(), ref_gen.len());
        for (a, b) in got_gen.iter().zip(&ref_gen) {
            assert_eq!(a.text, b.text);
            assert_eq!(a.log_prob.to_bits(), b.log_prob.to_bits());
        }
        assert_eq!(got_nw.len(), ref_nw.len());
        for (a, b) in got_nw.iter().zip(&ref_nw) {
            assert_eq!(a.text, b.text);
            assert_eq!(a.log_prob.to_bits(), b.log_prob.to_bits());
        }

        // Zero leaked cells after trim (only cached prefix of "你好" = <s> + 你 + 好 = 3 cells).
        zh.trim();
        assert_eq!(zh.session().used_cells(), 3);
    }

    // 4. JaLm mid-batch cancellation parity check.
    {
        let mut ja = JaLm::from_model(Arc::clone(&model), 4, false).unwrap();
        let mut fresh = JaLm::from_model(Arc::clone(&model), 4, false).unwrap();
        let cands = s(&["あい", "東京"]);

        let ref_sc = fresh.score("東京", "あい", &cands).unwrap();
        let ref_sf = fresh.score_fast("東京", "あい", &cands).unwrap();
        let ref_pl = fresh.plain("東京", &cands).unwrap();
        let ref_gen = fresh.generate("東京", "あい", 2, 3).unwrap();
        let ref_nw = fresh.next_words("東京", 3).unwrap();
        let ref_nwf = fresh.next_words_fast("東京", &cands, 3).unwrap();

        for trigger in 1usize..=5 {
            // Reset the stale counter independently before each operation so every method
            // exercises mid-batch cancellation rather than exiting at entry after an earlier cancel.
            {
                let count = Arc::new(AtomicUsize::new(0));
                let c = Arc::clone(&count);
                ja.set_stale_check(move || c.fetch_add(1, Ordering::Relaxed) + 1 >= trigger);
                let sc = ja.score("東京あい", "あい", &cands).unwrap();
                assert_eq!(sc.len(), cands.len());
                if count.load(Ordering::Relaxed) >= trigger {
                    assert!(sc.iter().all(|v| *v == f32::NEG_INFINITY));
                }
                ja.clear_stale_check();
            }
            {
                let count = Arc::new(AtomicUsize::new(0));
                let c = Arc::clone(&count);
                ja.set_stale_check(move || c.fetch_add(1, Ordering::Relaxed) + 1 >= trigger);
                let sf = ja.score_fast("東京", "あい", &cands).unwrap();
                assert_eq!(sf.len(), cands.len());
                if count.load(Ordering::Relaxed) >= trigger {
                    assert!(sf.iter().all(|v| *v == f32::NEG_INFINITY));
                }
                ja.clear_stale_check();
            }
            {
                let count = Arc::new(AtomicUsize::new(0));
                let c = Arc::clone(&count);
                ja.set_stale_check(move || c.fetch_add(1, Ordering::Relaxed) + 1 >= trigger);
                let pl = ja.plain("東京", &cands).unwrap();
                assert_eq!(pl.len(), cands.len());
                if count.load(Ordering::Relaxed) >= trigger {
                    assert!(pl.iter().all(|v| *v == f32::NEG_INFINITY));
                }
                ja.clear_stale_check();
            }
            {
                let count = Arc::new(AtomicUsize::new(0));
                let c = Arc::clone(&count);
                ja.set_stale_check(move || c.fetch_add(1, Ordering::Relaxed) + 1 >= trigger);
                let gen = ja.generate("東京", "あい", 2, 3).unwrap();
                if count.load(Ordering::Relaxed) >= trigger {
                    assert!(gen.is_empty());
                }
                ja.clear_stale_check();
            }
            {
                let count = Arc::new(AtomicUsize::new(0));
                let c = Arc::clone(&count);
                ja.set_stale_check(move || c.fetch_add(1, Ordering::Relaxed) + 1 >= trigger);
                let nw = ja.next_words("東京", 3).unwrap();
                if count.load(Ordering::Relaxed) >= trigger {
                    assert!(nw.is_empty());
                }
                ja.clear_stale_check();
            }
            {
                let count = Arc::new(AtomicUsize::new(0));
                let c = Arc::clone(&count);
                ja.set_stale_check(move || c.fetch_add(1, Ordering::Relaxed) + 1 >= trigger);
                let nwf = ja.next_words_fast("東京", &cands, 3).unwrap();
                if count.load(Ordering::Relaxed) >= trigger {
                    assert!(nwf.is_empty());
                }
                ja.clear_stale_check();
            }
        }

        let got_sc = ja.score("東京", "あい", &cands).unwrap();
        let got_sf = ja.score_fast("東京", "あい", &cands).unwrap();
        let got_pl = ja.plain("東京", &cands).unwrap();
        let got_gen = ja.generate("東京", "あい", 2, 3).unwrap();
        let got_nw = ja.next_words("東京", 3).unwrap();
        let got_nwf = ja.next_words_fast("東京", &cands, 3).unwrap();

        for (a, b) in got_sc.iter().zip(&ref_sc) {
            assert_eq!(a.to_bits(), b.to_bits(), "ja score mismatch: {a} vs {b}");
        }
        for (a, b) in got_sf.iter().zip(&ref_sf) {
            assert_eq!(
                a.to_bits(),
                b.to_bits(),
                "ja score_fast mismatch: {a} vs {b}"
            );
        }
        for (a, b) in got_pl.iter().zip(&ref_pl) {
            assert_eq!(a.to_bits(), b.to_bits(), "ja plain mismatch: {a} vs {b}");
        }
        assert_eq!(got_gen.len(), ref_gen.len());
        for (a, b) in got_gen.iter().zip(&ref_gen) {
            assert_eq!(a.text, b.text);
            assert_eq!(a.log_prob.to_bits(), b.log_prob.to_bits());
        }
        assert_eq!(got_nw.len(), ref_nw.len());
        for (a, b) in got_nw.iter().zip(&ref_nw) {
            assert_eq!(a.text, b.text);
            assert_eq!(a.log_prob.to_bits(), b.log_prob.to_bits());
        }
        assert_eq!(got_nwf.len(), ref_nwf.len());
        for (a, b) in got_nwf.iter().zip(&ref_nwf) {
            assert_eq!(a.text, b.text);
            assert_eq!(a.log_prob.to_bits(), b.log_prob.to_bits());
        }

        ja.trim();
        assert_eq!(ja.session().used_cells(), 3);
    }
}
