# SebType's Chinese model

Born of the experiment of #259: can a small Chinese transformer, trained from scratch on openly licensed text
([SOURCES.md](SOURCES.md)), beat today's 中文 (Rime: rime-ice, 白霜's dictionary and octagram grammar) at the
first candidate, typo fixes and next words, at about the English model's size and speed? The harness is
`android/test/chinese-lm/`, and [docs/experiments/2026-11-16-chinese-lm.md](../../docs/experiments/2026-11-16-chinese-lm.md)
has its results. The keyboard's 中文 ships the model as `engines/sebtype-lm/chinese.sblm`; only the model, not
these scripts or their data, goes into the apps.

## The model

- `SebType-Next` Option 1A architecture (`16L / d=512 / ffn=1536 / H=8 / KV=2`, QK-Norm, Canon Conv1d(k=4),
  `1M×32` multi-order N-gram hash memory, `context=512`, `rms_norm_eps=1e-5`, `vocab=6,587`), exported via
  `tools/sebtype-lm/export_sblm.py` to `.sblm` (`Q4_0_4x8` body + `Q4_0` N-gram + `Q8_0` tied embeddings,
  50,107,328 bytes / 47.79 MiB, sha256 `8e22c7ff0edc4fdc1a8c7e1717352f8332d5b8a602d5501a9dbe808b2096c0f3`)
  and run by `sebtype-rt` (`engines/sebtype-lm/rt/`).
- **Shipped weights (`zh-soup30`, #826):** dev-selected WiSE-FT linear soup
  `0.30 × v0.5.0 + 0.40 × zh-ft3a + 0.30 × zh-ft3b` (no new external data sources, CC BY-SA 4.0).
  `v0.5.0` is trained from scratch on `r13b` (3.51B tokens, `avg3`). `zh-ft3a` (150M tokens / 286 steps,
  `lr=5e-5`, `muon-lr=3.5e-4`, seed `82631`) and `zh-ft3b` (250M tokens / 476 steps, `lr=4e-5`,
  `muon-lr=2.5e-4`, seed `82632`) are continual fine-tunes from `v0.5.0` on `50% r14d + 50% r13b` with
  `--span-loss-weight 1.25`, `--no-mtp`, `decay=0.40`, `qat=0.40`, and `avg3 [0.80,0.90,1.0]`.
  On the dev soup selection sweep (`r13_dev` / `r13_span` / `r13_wb` / `dl_dev` / `dl_span`), `zh-soup30`
  (`soup_30b_40a_30b`) reaches `2.71618 / 0.11318 / 0.12222 / 2.76825 / 0.27809` vs `v0.5.0`
  `2.72246 / 0.11431 / 0.12265 / 2.80172 / 0.28238`. On the full held-out Chinese harness (paired with
  dev-calibrated `kPlain = 5`, `kExtraTailMaxRank = 3` in `core/src/chinese.cpp`, calibrated on `r14d-avg2`
  across the 24 typed `r13/dev` sets: `+0.49` mean dev top-1, `+0.42` dev top-3, `−0.28` `clone_clutter`, 0
  dev regressions), weighted typing top-1 / top-3 across the 26 core typing sets (`n=5,859`, exact TSV counts)
  moves from `76.94 / 84.59%` (`4,508 / 4,956`, `v0.5.0`, `kPlain=3`) to `76.99 / 85.19%` (`4,511 / 4,991`,
  `zh-soup30`, `kPlain=5`; `+0.05 / +0.60 pp` combined; model-only `+0.00 / +0.31 pp` at `kPlain=3` and
  `−0.02 / +0.29 pp` at `kPlain=5`), with T1 `80.85 / 88.54% → 81.18 / 89.15%` (`+0.33 / +0.61 pp`),
  T2 `63.45 / 72.93% → 65.00 / 74.14%` (`+1.55 / +1.21 pp`), and next-word top-3 (`n=1,620` incl.
  `ctx-next-multiturn`) `29.32% → 29.63%` (`+0.31 pp`). Four `core/test/core_test.cpp` assertions were
  relaxed for `zh-soup30` (`gongshi` `公式` `r<3`, cold `suanxiangjichi` `蒜香鸡翅` `r<3`,
  `tushuguanxinjinhenduoshu` with `touch=1` under `fuzzy::ALL` `r<2`, and `ai` `爱` `r<2` while remaining
  pure-Han `#1`).
- A character vocabulary: SentencePiece `char` over the corpus's ~6,100 commonest characters, the letters a–z,
  and byte fallback for the rest (`tokenizer.py`). The context needs no word segmentation.
- **Pinyin examples in the text.** In front of a span of jieba words (once per ~30 characters, within a
  clause, at most 25 characters and 64 letters: core gives the model a whole long input, #563), the training
  text holds the letters typed for it: `<T>`, the letters, `<S>`, the span, `<E>`. The letters are its full
  pinyin (43 %), full pinyin with a phone typo or a single pinyin confusion, the app's fuzzy pairs among them
  (24 %), whole-span fuzzy pinyin (`common.fuzzy_span`: flat/retroflex and/or front/back nasal confusions across
  eligible syllables, including compound confusions like `shen` → `seng`, #620, 3 %), initials only, zh/ch/sh
  whole in a third (10 %), its last syllable cut short (15 %) or some syllables abbreviated (5 %); half type lve
  and nve as lue and nue, as rime-ice takes them (`common.py`, `pack.py`).
  The pinyin is read for the whole clause, by pypinyin corrected by 白霜's dictionary (`common.py readings`).
  The loss skips the letters, wherever a training window starts (`test_train.py`): the model learns the span
  from them and the text before. A fifth of the spans end inside their last word, the rest of it following
  `<E>` as text, typed as the whole word reads (重 of 重庆 is chong). Some examples also come as the loader
  writes them, `<s>`, the text before the span and the example, so the model learns to read that too (#557).
- **Word ends.** A fifth special token, `<B>`, is never an input: its logit is trained, by binary cross-entropy,
  to say whether a word (by jieba) ends at each character. Next-word prediction uses it to know where to stop,
  and a candidate's score includes it at the candidate's last character: as spans may stop inside a word, it
  learns there from the text, not from the letters running out, so 剪个深 for `jiangeshen` scores low (#502).

In the loader (`engines/sebtype-lm/zh_lm.cpp`, which the harness and core/ share), the model scores Rime's first candidates as
`context <T>letters<S>candidate<E>` and re-ranks them with Rime's order (`rerank`, `rankWeight`); it can add
its own candidates by beam search (`generate`), and with nothing typed it proposes next words. The first 5
(`kPlain = 5`, with Tier-3 extra-tail pulls capped at `kExtraTailMaxRank = 3`) are
then re-ordered with part of their probability as plain text after the context added (`plain()`; `plain`,
`ownPlain`, `plainTop`): given the letters, the model must spell them out once it has picked a first character,
so the example's score alone can't tell a text whose first character fits but whose rest doesn't (剪个深 for
`jiangeshen`, #502). `tune.py`
tunes those settings on dev sets (`make_sets.py --dev`), never on the test sets.

## Running it

On yanglab16, with the corpus, checkpoints and logs in `~/scratch/SebType/<issue>/`:

```sh
tools/chinese-lm/fetch.sh RUN_DIR                       # venv and corpus sources (~14 GB kept; the
                                                        # meetings' archives stream by, ~100 GB, once)
tools/chinese-lm/prepare.sh RUN_DIR                     # readings, dev sets, corpus (overlap.py checks it),
                                                        # tokenizer, packed tokens; a step reruns when its inputs change
python android/test/chinese-lm/make_sets.py RUN_DIR/data/src RUN_DIR/data/readings.tsv android/test/chinese-lm/sets \
    --exclude-corpus RUN_DIR/data/corpus                # only when rebuilding the committed test sets against an existing corpus
python tools/sebtype-lm/train_sblm.py zh --data-dir RUN_DIR/data --work-dir RUN_DIR/ckpt/zh   # one GPU (Muon+WSD+QAT+avg3)
tools/chinese-lm/select.sh RUN_DIR zh                   # the best .pt checkpoint on the dev sets, and its export's parity
cp RUN_DIR/select/zh/BEST.sblm engines/sebtype-lm/chinese.sblm
android/test/chinese-lm/run.sh                          # from nobara-pc: the harness, and the bar against the
                                                        # default branch's model run beside it
```

A pilot leaves one chat source out (`pack.py RUN_DIR train 0 -SOURCE`, then a short training run on the
packed file) to see what the source does on the dev sets.

For r13 (#638), generate the synthetic colloquial corpus with the pinned local `Qwen/Qwen4-35B-A3B-FP8`
snapshot (optionally sharded across GPUs with `--shard K/N` and combined with `--merge`, capping repeated
6-character prefixes):

```sh
qwen4_python tools/chinese-lm/generate_colloquial.py QWEN4_DIR THUOCL_chengyu.txt \
    RUN_DIR/synthetic/shard0.tsv 100000 638 --shard 0/3 --max-prefix6 20 --batch-size 24
qwen4_python tools/chinese-lm/generate_colloquial.py QWEN4_DIR THUOCL_chengyu.txt \
    RUN_DIR/synthetic/shard1.tsv 100000 638 --shard 1/3 --max-prefix6 20 --batch-size 24
qwen4_python tools/chinese-lm/generate_colloquial.py QWEN4_DIR THUOCL_chengyu.txt \
    RUN_DIR/synthetic/shard2.tsv 100000 638 --shard 2/3 --max-prefix6 20 --batch-size 24
python tools/chinese-lm/generate_colloquial.py --merge \
    RUN_DIR/data/src/synthetic-colloquial.tsv RUN_DIR/synthetic/shard0.tsv RUN_DIR/synthetic/shard1.tsv RUN_DIR/synthetic/shard2.tsv \
    --max-prefix6 20 --seed 638
```

After 8B training, cosine-tail checkpoint averaging (`average.py`) can be evaluated alongside single checkpoints
on the dev sets (`select.sh`):

```sh
python tools/chinese-lm/average.py RUN_DIR/ckpt/r13/avg3 \
    RUN_DIR/ckpt/r13/step-13500 RUN_DIR/ckpt/r13/step-15000 RUN_DIR/ckpt/r13
```

`qwen4_python` is a separate generation venv (`transformers==5.26.0`, `accelerate==1.16.0`, PyTorch with CUDA
13.2): `requirements.txt` pins `transformers==5.23.0` for training, which rejects `qwen4_moe` and omits
`accelerate` (used by `device_map="auto"`).

[SOURCES.md](SOURCES.md) records the source revisions and final counts.

`python` is the venv's (`~/scratch/SebType/cache/chinese-lm-venv/bin/python -I`). The data steps use 12 to 16
processes, leaving most of the shared machine free. Training needs one idle GPU (`nvidia-smi`).

`tune.py --core` (#572) simulates and tunes `core/src/chinese.cpp`'s ranking weights (`rank()`, `fix()`, `list()`)
on dev sets (`CHINESE_CORE=only android/test/chinese-lm/bench.sh --dev ... coreDump=1`), verifying exact parity
against `core.dev-*.tsv` before searching. Legacy mode (`tune.py DEV_DIR DUMP_DIR`) tunes zhbench's model stack.
