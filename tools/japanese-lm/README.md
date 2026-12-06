# SebType's Japanese model

SebType's tiny Llama-architecture Japanese language model (`engines/sebtype-lm/japanese.gguf`, #565), trained from scratch on openly licensed Japanese text ([SOURCES.md](SOURCES.md)) and loaded by `engines/sebtype-lm/ja_lm.{h,cpp}` on llama.cpp with zero extra runtime dependencies.

## Architecture & training format

- **Model:** 8-layer Llama (`hidden_size=384`, `intermediate_size=1024`, `num_attention_heads=6`, `num_key_value_heads=6`, tied embeddings, `context=256`, `vocab_size=5,500`, 16.3M parameters) exported to `Q8_0` GGUF (17.42 MB).
- **Tokenizer (`tokenizer.py`):** SentencePiece `char` model (`character_coverage=0.9998`, `byte_fallback=True`, `normalization_rule_name="identity"`, `add_dummy_prefix=False`) with guaranteed single-token coverage for all Hiragana (`ぁ-ゖ`), Katakana (`ァ-ヶ`), `ー`, `々`, ASCII `a-z`, `'`, `-`, and the 4 special tokens `<T>`, `<S>`, `<E>`, `<B>`.
- **Canonical hiragana `<T>` examples (`pack.py`):**
  - Inline format: `context <T>にほんごをべんきょうする<S>日本語を勉強する<E>`.
  - `<T>` mix: 55 % clean canonical hiragana (from SudachiPy `SplitMode.B`), 20 % noisy hiragana (simulated QWERTY/dakuten/swap/omit romaji typos run through the romaji→hiragana FSM — which intentionally retains unconverted mid-string ASCII like `にほgの` just as the runtime romaji FSM does — plus kana-level slips), 15 % 2–5 mora prefix completion (for 1–2 morpheme kanji/katakana spans ≥4 morae), and 10 % partial trailing ASCII romaji (`にほんg` → `日本語`).
  - 20 % of cuttable spans end mid-morpheme (`CUT`) so `<B>` learns genuine morpheme endings at `<E>`.
  - Standalone loader-shaped examples (`LOADER=0.15`, `EMPTY=0.5`) and per-source empty-field clause examples (`ALONE_PER_SOURCE=1..3`) match runtime `ja_lm::Model::score()` prefix shapes.
- **Word boundaries (`<B>`):** Never appears in input text; trained via binary cross-entropy on SudachiPy `SplitMode.B` morpheme ends for `nextWords()` and candidate end scoring.
- **Train-split lexicon counts (`corpus.py --counts`):** Published only after `overlap.py --audit-sources` passes; emits reading/surface unigrams (`U\treading\tsurface\tcount`) and surface bigrams (`B\tw1\tw2\tcount`) matching `data/japanese/build.py`'s `load_corpus_counts()` for Stage 3's `ja.dict` frequency blending.

## Results (`ja-r1`)

- **Full 8B run (`ja-r1`, 15,258 steps on 1× H100 NVL, 80 min over 6 rebalanced shards `train.0..5` = 5.96B unique packed tokens):** `dev_loss 2.4320`, `span_loss 0.2257`, `boundary_loss 0.1105` (re-evaluated on clean `dev.0` with all held-out `test` paragraphs excluded; 0/0 train & dev leaks across all 9 sources).
- **Exported model (`engines/sebtype-lm/japanese.gguf`):** 17,420,992 bytes (17.42 MB `Q8_0`), SHA-256 `16d92420b91f910c4ea715a694102679d8fb068f850a3e57cad25eea01dc2a9b`, 16.3M parameters, 5,500 vocab pieces (CC BY-SA 4.0; see `NOTICE` and `SOURCES.md`).
- **GGUF parity (`parity.py` vs PyTorch fp32):**
  - `score()`: 72 scores across 27 probes (including multi-line >64-char final line and `<0xXX>` byte-fallback chars `🍣`/`𠀋`), **0.0309 nats** median diff (max 0.3555), **0/27** top-1 mismatches (margin > 0.1 nats).
  - `plain()`: 9 scores across 4 probes (including multi-line >64-char final line), **0.0880 nats** median diff (max 0.5044).
- **Qualitative probes (`ja_lm_test --score` / `--probe`):**
  - Greetings & hiragana-stay: `ありがとうございます` (-0.06) vs `有難うございます` (-4.43); `おはようございます` (-0.02) vs `お早うございます` (-4.54); `よろしくお願いします` (-3.44) vs `宜しくお願いします` (-6.42); `こと` (-0.58) vs `事` (-0.95); `ください` (-0.13) vs `下さい` (-2.14).
  - Homophones: `音楽を|きく` → `聴く` (-0.40) vs `聞く` (-1.47); `薬が|きく` → `効く` (-0.05) vs `利く` (-5.25); `話を|きく` → `聞く` (-0.11) vs `聴く` (-2.71); `朝|はやい` → `早い` (-0.05) vs `速い` (-4.24); `走るのが|はやい` → `速い` (-0.28) vs `早い` (-1.54); `川に|はし` → `橋` (-0.13) vs `端` (-8.12); `ご飯を|はし` → `箸` (-1.40) vs `橋` (-9.09); `道の|はし` → `橋` (-0.06) vs `端` (-3.87) *(miss — road/bridge association)*.
  - Katakana, prefix completion, partial romaji, keigo `nextWords()`: `コンピューター` (-0.00), `スマートフォン` (-0.00), `東京から|しんかん` → `新幹線` (-0.72) vs `新館` (-7.58), `これは|にほんg` → `日本語` (-0.01), `お世話になっており` → `ます` (-0.32), `よろしくお願いいたし` → `ます` (-0.02).

## Running the pipeline

All downloads are capped at 35 MB/s (`tools/check-downloads.py`).

```sh
# 1. Fetch open sources & set up shared venv
tools/japanese-lm/fetch.sh ~/scratch/SebType/ja-lm

# 2. Build deduped dev sets, clean overlap-audited corpus, corpus-counts.tsv, tokenizer, and 6 shards
tools/japanese-lm/prepare.sh ~/scratch/SebType/ja-lm

# 3. Unit tests (includes make_sets.py parity and data/japanese/build.py corpus-counts round-trip)
~/scratch/SebType/cache/japanese-lm-venv/bin/python tools/japanese-lm/test_train.py

# 4. Train on lab GPU (via tmux track.sh gpu)
~/scratch/SebType/cache/japanese-lm-venv/bin/python tools/japanese-lm/train.py \
    ~/scratch/SebType/ja-lm tools/japanese-lm/config.json

# 5. Export Q8_0 GGUF & verify loader + PyTorch parity (score() + plain())
tools/japanese-lm/export.sh ~/scratch/SebType/ja-lm/ckpt/ja-r1 engines/sebtype-lm/japanese.gguf
ja_lm_test engines/sebtype-lm/japanese.gguf
~/scratch/SebType/cache/japanese-lm-venv/bin/python tools/japanese-lm/parity.py \
    ~/scratch/SebType/ja-lm/ckpt/ja-r1 engines/sebtype-lm/japanese.gguf /path/to/ja_lm_test
```
