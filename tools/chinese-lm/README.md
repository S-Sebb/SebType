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
  50,107,328 bytes, sha256 `90307ad81a1383aab3bcd51d8f84f0345ef6b2b775b67bb7e84838e435da6194`) and run by
  `sebtype-rt` (`engines/sebtype-lm/rt/`).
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
its own candidates by beam search (`generate`), and with nothing typed it proposes next words. The first 3 are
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
