# Training data for SebType's Japanese model

Openly licensed text only (strict zero-NC, zero-GPL). None of it is user words, user dictionaries, or
personal data. Every source is pinned by revision/checksum in `fetch.sh`, and its licence was verified
at that revision.

| Source | What the corpus takes | Mix (`pack.py`) | Licence | Revision / Checksum |
|---|---|---|---|---|
| [Japanese Wikipedia](https://huggingface.co/datasets/wikimedia/wikipedia) (`20231101.ja`) | Article paragraphs (`clean_line`, ≥10 chars) | Base (`0.6` pass) | CC BY-SA (3.0 on dataset card; Wikipedia text is CC BY-SA 4.0 and GFDL), by Wikipedia contributors | `b04c8d1ceb2f5cd4588862100d08de323dccfbaa` |
| [Japanese Wikinews](https://dumps.wikimedia.org/jawikinews/20261101/) (`2026-11-01`) | Published (`{{公開中`) articles excluding the 600 newest (200 test + 400 dev) | Base (`3.0` passes) | CC BY 2.5, by Wikinews contributors | `jawikinews-20261101-pages-articles.xml.bz2` (SHA-1 `cc3ae265fac6bc251751b71547ea74aab10e0150`) |
| [Aozora Bunko Clean](https://huggingface.co/datasets/globis-university/aozorabunko-clean) | Modernized (`新字新仮名`) public-domain Japanese prose & dialogue, filtered for modern kana orthography | Share (`6 %`, ≤4 passes) | Public Domain works; dataset packaging CC BY 4.0 | `42a9c9c0f1d67e6a5554d9bea4201973dc9b049c` |
| [Tatoeba](https://tatoeba.org/) (Japanese sentences, 2026-12-05 snapshot) | Everyday conversational Japanese sentences (hashed on punctuation-stripped text) | Share (`4 %`, ≤4 passes) | CC BY 2.0 FR, by Tatoeba contributors | `jpn_sentences_detailed-20261205.tsv.bz2` (SHA-256 `cbf85d24159df371df975566771411425f84403b105bc38cc9be0f871a1aeb15`) |
| [OpenAssistant oasst2](https://huggingface.co/datasets/OpenAssistant/oasst2) (`lang=ja`) | User prompts and assistant paragraphs without list items or AI-isms | Share (`2 %`, ≤4 passes) | Apache-2.0 | `179dd21fc55192153d94adb0e0ce8f69e222bf75` |
| [CohereForAI Aya Dataset](https://huggingface.co/datasets/CohereForAI/aya_dataset) (`language=Japanese`) | Human-written Japanese prompts and answers (list items and AI-isms stripped) | Share (`2 %`, ≤4 passes) | Apache-2.0 | `f9ea04583f02a8f86404ff6c58bf75fe637df8a2` |
| [Japanese Wikisource](https://dumps.wikimedia.org/jawikisource/20261101/) (`2026-11-01`) | Modern-kana paragraphs from namespace 0 (pre-1946 archaic orthography and kanbun rejected) | Share (`2 %`, ≤4 passes) | CC BY-SA 4.0, by Wikisource contributors | `jawikisource-20261101-pages-articles.xml.bz2` (SHA-1 `03138b7c851707ccd5b2a1a247168f134b94f7e1`) |
| [Japanese Wikibooks](https://dumps.wikimedia.org/jawikibooks/20261101/) (`2026-11-01`) | Namespace 0 prose paragraphs | Share (`1.5 %`, ≤4 passes) | CC BY-SA 4.0, by Wikibooks contributors | `jawikibooks-20261101-pages-articles.xml.bz2` (SHA-1 `e5015c5e7d2d168d30354444b999f3db858bfe65`) |
| [Japanese Wikivoyage](https://dumps.wikimedia.org/jawikivoyage/20261101/) (`2026-11-01`) | Namespace 0 travel paragraphs | Share (`1.5 %`, ≤4 passes) | CC BY-SA 4.0, by Wikivoyage contributors | `jawikivoyage-20261101-pages-articles.xml.bz2` (SHA-1 `9199281c42c687fa1d0a02167a4d3f4a24f376ff`) |

## Explicitly excluded sources

- **Japanese Wikiquote (`jawikiquote`)**: Never included (third-party quotation copyright ambiguity).
- **ReazonSpeech**: Skipped to avoid CDLA-Sharing-1.0 vs CC BY-SA 4.0 compatibility questions.
- **Auto-translated datasets (e.g. `databricks-dolly-15k-ja`)**: Skipped where machine-translator terms are unspecified.
- **BCCWJ / NINJAL, JESC / OpenSubtitles, CC-100 / mC4 / OSCAR**: Skipped (proprietary/NC, copyrighted subtitles, or unverified web scrapes).

## Tools shaping training data

- [SudachiPy](https://github.com/WorksApplications/sudachi.rs) & [SudachiDict-core](https://github.com/WorksApplications/SudachiDict) (Apache-2.0) for morpheme boundaries (`SplitMode.B`) and contextual hiragana readings (zero GPL tools).

## Zero-overlap & split hygiene (`common.py`, `corpus.py`, `overlap.py`)

- Document splits (`HELD` and `split()` in `common.py`) match `android/test/japanese-lm/make_sets.py` verbatim:
  - Wikinews: 200 newest published articles = test, next 400 = dev, remaining = train.
  - Tatoeba: deterministic MD5 split on punctuation-stripped `norm_dedup_key` (5 % test, 5 % dev, 90 % train).
  - oasst2: deterministic MD5 split by `message_tree_id` (15 % test, 15 % dev, 70 % train).
  - Wikivoyage & Wikibooks: deterministic MD5 split by page ID (3 % test, 3 % dev, 94 % train).
  - Wikipedia: deterministic MD5 split by article ID (1 % test, 1 % dev, 98 % train).
- Test-split documents are never read. Dev-split documents go only to `*.dev.txt` (dev loss).
- Global deduplication across all sources drops any line seen in any other source or in dev/test.
- Any training line sharing ≥10 consecutive chars with any committed test set (`android/test/japanese-lm/sets/*.tsv`) or dev set (`RUN_DIR/dev/*.tsv`), containing any 6–9 char item verbatim, or matching any held-out normalized target/clause (≥6 chars) is dropped.
- `overlap.py` runs as a hard pre-training gate and must report **0 matches** across both raw and normalized checks.

## Final corpus & export counts (`ja-r1`)

- **Train corpus (9 sources, zero Wikiquote):** 26,454,262 unique train lines (~1.85B characters across Wikipedia 1,689.7M, Aozora Bunko 139.4M, Wikisource 10.1M, Tatoeba 3.9M, Wikibooks 1.6M, Wikinews 1.2M, Aya 0.6M, Wikivoyage 0.13M, oasst2 0.09M).
- **Zero-overlap gate (`overlap.py`):** 0 corpus lines sharing ≥10 chars (or whole 6–9 char item) across 10,600 committed test + dev items; 0 corpus lines matching ≥6-char normalized clause targets across 4,435 targets.
- **Train-split lexicon counts (`corpus-counts.tsv`):** 1,038,723 surface+reading unigrams and 9,078,491 surface bigrams exported strictly from the overlap-verified training corpus.
- **Packed training shards:** 4 shards (`train.0..3`, 8.73B tokens total), 5,500-piece SentencePiece `char` tokenizer (99.98% character coverage).

## Model licence

The trained model (`engines/sebtype-lm/japanese.gguf`) is licensed under **CC BY-SA 4.0** (matching `engines/sebtype-lm/chinese.gguf` and `engines/sebtype-lm/english.gguf`) because share-alike Wikimedia sources contribute to training. All scripts in `tools/japanese-lm/` and `engines/sebtype-lm/ja_lm.{h,cpp}` are **Apache-2.0**.
