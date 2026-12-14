# SebType's Japanese model

SebType's `SebType-Next` Japanese language model (`engines/sebtype-lm/japanese.sblm`, #565, #790), trained from scratch on openly licensed Japanese text ([SOURCES.md](SOURCES.md)) and loaded by `engines/sebtype-lm/ja_lm.{h,cpp}` on `sebtype-rt` with zero external runtime dependencies.

## Architecture & training format

- **Model (`SebType-Next` 0.5.0):** 16-layer GQA transformer (`d=512`, `ffn=1536`, `n_heads=8`, `n_kv=2`, `head_dim=64`, QK-Norm, RoPE `theta=10000`, RMSNorm `eps=1e-5`, Canon causal depthwise `Conv1d(k=4)`, `1M×32` multi-order N-gram hash memory, tied embeddings, `context=512`, `vocab_size=5,500`, 84.71M total / 51.10M active params) trained with Muon + Adaptive WSD + final-15% `Q4_0`/`Q8_0` QAT + `avg3`, exported to `.sblm` (49.50 MB).
- **Tokenizer (`tokenizer.py`):** SentencePiece `char` model (`character_coverage=0.9998`, `byte_fallback=True`, `normalization_rule_name="identity"`, `add_dummy_prefix=False`) with guaranteed single-token coverage for all Hiragana (`ぁ-ゖ`), Katakana (`ァ-ヶ`), `ー`, `々`, ASCII `a-z`, `'`, `-`, and the 4 special tokens `<T>`, `<S>`, `<E>`, `<B>`.
- **Canonical hiragana `<T>` examples (`pack.py`):**
  - Inline format: `context <T>にほんごをべんきょうする<S>日本語を勉強する<E>`.
  - `<T>` mix: 55 % clean canonical hiragana (from SudachiPy `SplitMode.B`), 20 % noisy hiragana (simulated QWERTY/dakuten/swap/omit romaji typos run through the romaji→hiragana FSM — which intentionally retains unconverted mid-string ASCII like `にほgの` just as the runtime romaji FSM does — plus kana-level slips), 15 % 2–5 mora prefix completion (for 1–2 morpheme kanji/katakana spans ≥4 morae), and 10 % partial trailing ASCII romaji (`にほんg` → `日本語`).
  - 20 % of cuttable spans end mid-morpheme (`CUT`) so `<B>` learns genuine morpheme endings at `<E>`.
  - Standalone loader-shaped examples (`LOADER=0.15`, `EMPTY=0.5`) and per-source empty-field clause examples (`ALONE_PER_SOURCE=1..3`) match runtime `ja_lm::Model::score()` prefix shapes.
- **Word boundaries (`<B>`):** Never appears in input text; trained via binary cross-entropy on SudachiPy `SplitMode.B` morpheme ends for `nextWords()` and candidate end scoring.
- **Train-split lexicon counts (`corpus.py --counts`):** Published only after `overlap.py --audit-sources` passes; emits reading/surface unigrams (`U\treading\tsurface\tcount`) and surface bigrams (`B\tw1\tw2\tcount`) matching `data/japanese/build.py`'s `load_corpus_counts()` for Stage 3's `ja.dict` frequency blending.

## Results (`SebType-Next` 0.5.0 on `ja-r1` corpus)

- **Training (6.68B tokens, 12,750 steps, `avg3` of 11,625 / 12,187 / 12,750):** `Q4_0_target` `ctx=512` `dev_loss 2.2130` (`PPL 9.14`, `-0.2131 nats` vs 0.4.4 `ja-r1` `2.4261`), `span_loss 0.1661` (`-26.2%` vs `0.2252`).
- **Exported model (`engines/sebtype-lm/japanese.sblm`):** 49,499,648 bytes (47.21 MiB), SHA-256 `115cdbfdfe5f38037f8db67d40a883c5995f07aead83359fe9969cf3d00c286e` (`ja-r1` 6.68B + 1.0B continual FT 50/50 long-context + replay from the same `ja-r1` sources, zero new external sources added, #815), 84.71M total / 51.10M active parameters, 5,500 vocab pieces (CC BY-SA 4.0; see `NOTICE` and `SOURCES.md`).
- **`.sblm` parity (`tools/sebtype-lm/parity_test.py` & `sblm-parity`):** exact SentencePiece tokenizer parity, `0.00e+00` tree/batch vs sequential diff, and `< 0.02 nats` median diff vs PyTorch `Q4_0` + `Q8_0`.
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
~/scratch/SebType/cache/japanese-lm-venv/bin/python tools/sebtype-lm/train_sblm.py \
    ja --data-dir ~/scratch/SebType/ja-lm/data --work-dir ~/scratch/SebType/ja-lm/ckpt/ja

# 5. Export .sblm & verify loader + PyTorch parity
tools/japanese-lm/export.sh ~/scratch/SebType/ja-lm/ckpt/ja/avg3.pt ~/scratch/SebType/ja-lm/data/tokenizer.model engines/sebtype-lm/japanese.sblm
ja_lm_test engines/sebtype-lm/japanese.sblm
~/scratch/SebType/cache/japanese-lm-venv/bin/python tools/japanese-lm/parity.py \
    ~/scratch/SebType/ja-lm/ckpt/ja/avg3.pt engines/sebtype-lm/japanese.sblm /path/to/ja_lm_test
```
