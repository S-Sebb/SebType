# SebType's Japanese model

SebType's tiny Llama-architecture Japanese language model (`engines/sebtype-lm/japanese.gguf`, #565), trained from scratch on openly licensed Japanese text ([SOURCES.md](SOURCES.md)) and loaded by `engines/sebtype-lm/ja_lm.{h,cpp}` on llama.cpp with zero extra runtime dependencies.

## Architecture & training format

- **Model:** 8-layer Llama (`hidden_size=384`, `intermediate_size=1024`, `num_attention_heads=6`, `num_key_value_heads=6`, tied embeddings, `context=256`, `vocab_size≈5,500`, ~16.3M parameters) exported to `Q8_0` GGUF (~17 MB).
- **Tokenizer (`tokenizer.py`):** SentencePiece `char` model (`character_coverage=0.9998`, `byte_fallback=True`, `normalization_rule_name="identity"`, `add_dummy_prefix=False`) with guaranteed single-token coverage for all Hiragana (`ぁ-ゖ`), Katakana (`ァ-ヶ`), `ー`, `々`, ASCII `a-z`, `'`, `-`, and the 4 special tokens `<T>`, `<S>`, `<E>`, `<B>`.
- **Canonical hiragana `<T>` examples (`pack.py`):**
  - Inline format: `context <T>にほんごをべんきょうする<S>日本語を勉強する<E>`.
  - `<T>` mix: 55 % clean canonical hiragana (from SudachiPy `SplitMode.B`), 20 % noisy hiragana (simulated QWERTY/dakuten/swap/omit romaji typos run through the romaji→hiragana FSM — which intentionally retains unconverted mid-string ASCII like `にほgの` just as the runtime romaji FSM does — plus kana-level slips), 15 % 2–5 mora prefix completion (for 1–2 morpheme kanji/katakana spans ≥4 morae), and 10 % partial trailing ASCII romaji (`にほんg` → `日本語`).
  - 20 % of cuttable spans end mid-morpheme (`CUT`) so `<B>` learns genuine morpheme endings at `<E>`.
  - Standalone loader-shaped examples (`LOADER=0.15`, `EMPTY=0.5`) and empty-field clause examples (`ALONE=2` for SHARE sources) match runtime `ja_lm::Model::score()` prefix shapes.
- **Word boundaries (`<B>`):** Never appears in input text; trained via binary cross-entropy on SudachiPy `SplitMode.B` morpheme ends for `nextWords()` and candidate end scoring.
- **Train-split lexicon counts (`corpus.py --counts-out`):** Exports deduplicated, zero-overlap train-split surface/reading unigrams (`U\tsurface\treading\tcount`) and surface bigrams (`B\tw1\tw2\tcount`) for Stage 3's `ja.dict` frequency blending.

## Results (`ja-r1`)

- **1B pilot (`ja-pilot-1b`, 1,907 steps on 1× H100, 11 min):** `dev_loss 2.5393`, `span_loss 0.1699`, `boundary_loss 0.0802`.
- **Full 8B run (`ja-r1`, 15,258 steps on 1× RTX PRO 6000, 104 min):** `dev_loss 2.3451`, `span_loss 0.1355`, `boundary_loss 0.0684`.
- **Exported model (`engines/sebtype-lm/japanese.gguf`):** 17,420,992 bytes (17.42 MB `Q8_0`), SHA-256 `fb7c5dda0e5b37deeb03ef9f1bf370cdbcfd1e1ef889483f76f22f78e7f021d4`, 16.3M parameters, 5,500 vocab pieces (CC BY-SA 4.0; see `NOTICE` and `SOURCES.md`).
- **GGUF parity (`parity.py` vs PyTorch fp32):** 0.0255 nats median diff, 0/21 top-1 mismatches (margin > 0.1 nats); `ja_lm_test` passes all 5 checks.

## Running the pipeline

All downloads are capped at 35 MB/s (`tools/check-downloads.py`).

```sh
# 1. Fetch open sources & set up shared venv
tools/japanese-lm/fetch.sh ~/scratch/SebType/ja-lm

# 2. Build dev sets, overlap-filtered corpus (+ corpus-counts.tsv), tokenizer, and packed shards
tools/japanese-lm/prepare.sh ~/scratch/SebType/ja-lm

# 3. Unit tests
~/scratch/SebType/cache/japanese-lm-venv/bin/python tools/japanese-lm/test_train.py

# 4. Train on lab GPU (via tmux track.sh gpu)
~/scratch/SebType/cache/japanese-lm-venv/bin/python tools/japanese-lm/train.py \
    ~/scratch/SebType/ja-lm tools/japanese-lm/config.json

# 5. Export Q8_0 GGUF & verify loader + PyTorch parity
tools/japanese-lm/export.sh ~/scratch/SebType/ja-lm/ckpt/ja-r1 engines/sebtype-lm/japanese.gguf
ja_lm_test engines/sebtype-lm/japanese.gguf
~/scratch/SebType/cache/japanese-lm-venv/bin/python tools/japanese-lm/parity.py \
    ~/scratch/SebType/ja-lm/ckpt/ja-r1 engines/sebtype-lm/japanese.gguf /path/to/ja_lm_test
```
