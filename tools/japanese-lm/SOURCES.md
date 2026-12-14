# Training data for SebType's Japanese model

Openly licensed text only (strict zero-NC, zero-GPL). None of it is user words, user dictionaries, or
personal data. Every source is pinned by revision/checksum in `fetch.sh`, and its licence was verified
at that revision.

| Source | What the corpus takes | Passes / Realized char share (`pack.py`) | Train lines / chars | Licence | Revision / Checksum |
|---|---|---|---|---|---|
| [Japanese Wikipedia](https://huggingface.co/datasets/wikimedia/wikipedia) (`20231101.ja`) | Article paragraphs (`clean_line`, ≥10 chars) | `0.22` pass (**84.00 %**) | 24,635,449 / 1,738.54M | CC BY-SA (3.0 on dataset card; Wikipedia text is CC BY-SA 4.0 and GFDL), by Wikipedia contributors | `b04c8d1ceb2f5cd4588862100d08de323dccfbaa` |
| [Tatoeba](https://tatoeba.org/) (Japanese sentences, 2026-12-05 snapshot) | Everyday conversational Japanese sentences (hashed on punctuation-stripped text) | `6.00` passes + `ALONE=3` (**5.22 %**) | 220,522 / 3.96M | CC BY 2.0 FR, by Tatoeba contributors | `jpn_sentences_detailed-20261205.tsv.bz2` (SHA-256 `cbf85d24159df371df975566771411425f84403b105bc38cc9be0f871a1aeb15`) |
| [Aozora Bunko Clean](https://huggingface.co/datasets/globis-university/aozorabunko-clean) | Modernized (`新字新仮名`), verified public-domain (`作品著作権フラグ=なし`, `人物著作権フラグ=なし`) prose & dialogue, modern-kana filtered | `0.16` pass + `ALONE=1` (**4.91 %**) | 1,818,909 / 139.86M | Public Domain works; dataset packaging CC BY 4.0 | `42a9c9c0f1d67e6a5554d9bea4201973dc9b049c` |
| [Japanese Wikinews](https://dumps.wikimedia.org/jawikinews/20261101/) (`2026-11-01`) | Published (`{{公開中`) articles excluding the 600 newest (200 test + 400 dev) | `6.00` passes + `ALONE=3` (**1.73 %**) | 10,370 / 1.32M | CC BY 2.5, by Wikinews contributors | `jawikinews-20261101-pages-articles.xml.bz2` (SHA-1 `cc3ae265fac6bc251751b71547ea74aab10e0150`) |
| [Japanese Wikibooks](https://dumps.wikimedia.org/jawikibooks/20261101/) (`2026-11-01`) | Namespace 0 prose paragraphs | `5.00` passes + `ALONE=2` (**1.71 %**) | 24,157 / 1.56M | CC BY-SA 4.0, by Wikibooks contributors | `jawikibooks-20261101-pages-articles.xml.bz2` (SHA-1 `e5015c5e7d2d168d30354444b999f3db858bfe65`) |
| [Japanese Wikisource](https://dumps.wikimedia.org/jawikisource/20261101/) (`2026-11-01`) | Modern-kana paragraphs from namespace 0 (pre-1946 archaic orthography and kanbun rejected) | `0.60` pass + `ALONE=1` (**1.34 %**) | 107,059 / 10.15M | CC BY-SA 4.0, by Wikisource contributors | `jawikisource-20261101-pages-articles.xml.bz2` (SHA-1 `03138b7c851707ccd5b2a1a247168f134b94f7e1`) |
| [CohereForAI Aya Dataset](https://huggingface.co/datasets/CohereForAI/aya_dataset) (`language=Japanese`) | Human-written Japanese prompts and answers (list items and AI-isms stripped) | `6.00` passes + `ALONE=3` (**0.82 %**) | 12,602 / 0.62M | Apache-2.0 | `f9ea04583f02a8f86404ff6c58bf75fe637df8a2` |
| [Japanese Wikivoyage](https://dumps.wikimedia.org/jawikivoyage/20261101/) (`2026-11-01`) | Namespace 0 travel paragraphs | `5.00` passes + `ALONE=2` (**0.14 %**) | 1,711 / 0.13M | CC BY-SA 4.0, by Wikivoyage contributors | `jawikivoyage-20261101-pages-articles.xml.bz2` (SHA-1 `9199281c42c687fa1d0a02167a4d3f4a24f376ff`) |
| [OpenAssistant oasst2](https://huggingface.co/datasets/OpenAssistant/oasst2) (`lang=ja`) | User prompts and assistant paragraphs without list items or AI-isms | `6.00` passes + `ALONE=3` (**0.12 %**) | 2,079 / 0.09M | Apache-2.0 | `179dd21fc55192153d94adb0e0ce8f69e222bf75` |

Realized raw-character mix across all 9 sources: **84.00 %** Wikipedia, **9.75 %** modern conversational/news/how-to (`tatoeba` 5.22 %, `wikinews` 1.73 %, `wikibooks` 1.71 %, `aya` 0.82 %, `wikivoyage` 0.14 %, `oasst2` 0.12 % — sum of unrounded shares 9.75 %, amplified further in conversion examples by `ALONE=2..3`), and **6.25 %** modernized archival prose (`aozora` 4.91 %, `wikisource` 1.34 %).

## Explicitly excluded sources

- **Japanese Wikiquote (`jawikiquote`)**: Never included (third-party quotation copyright ambiguity).
- **ReazonSpeech**: Skipped to avoid CDLA-Sharing-1.0 vs CC BY-SA 4.0 compatibility questions.
- **Auto-translated datasets (e.g. `databricks-dolly-15k-ja`)**: Skipped where machine-translator terms are unspecified.
- **BCCWJ / NINJAL, JESC / OpenSubtitles, CC-100 / mC4 / OSCAR**: Skipped (proprietary/NC, copyrighted subtitles, or unverified web scrapes).

## Tools shaping training data

- [SudachiPy](https://github.com/WorksApplications/sudachi.rs) & [SudachiDict-core](https://github.com/WorksApplications/SudachiDict) (Apache-2.0) for morpheme boundaries (`SplitMode.B`) and contextual hiragana readings (zero GPL tools).

## Zero-overlap & split hygiene (`common.py`, `corpus.py`, `overlap.py`)

- Document splits (`HELD` and `split()` in `common.py`) match `android/test/japanese-lm/make_sets.py` verbatim (verified by `test_train.py`):
  - Wikinews: 200 newest published articles = test, next 400 = dev, remaining = train.
  - Tatoeba: deterministic MD5 split on punctuation-stripped `norm_dedup_key` (5 % test, 5 % dev, 90 % train).
  - oasst2: deterministic MD5 split by `message_tree_id` (15 % test, 15 % dev, 70 % train).
  - Wikivoyage & Wikibooks: deterministic MD5 split by page ID (3 % test, 3 % dev, 94 % train).
  - Wikipedia: deterministic MD5 split by article ID (1 % test, 1 % dev, 98 % train).
- Dev sets generated by `prepare.sh` (`overlap.py --dedup-dev`) remove identical `(context, keys, target)` tuples that also appear in `android/test/japanese-lm/sets/` (including `mozc-words.tsv`: 10 tuples removed total; **0** remaining).
- Held-out `dev` and `test` paragraph keys across all 9 sources — including streaming Wikipedia and Wikimedia dumps — are collected separately **before** writing any lines into a clean staging directory (`corpus.part`), excluding `dev + test` keys from train and `test` keys from dev as well.
- Training lines sharing ≥10 consecutive chars with any non-formulaic test/dev item (skipping `mozc-words.tsv` and exempting shifted 10-grams of the 3 standalone polite greetings `ありがとうございます` / `おはようございます` / `よろしくお願いします`) or matching any ≥6-char normalized clause target in `sent-*`/`long-*`/`romaji-variants`/`typo` (exempting ONLY exact standalone matches to those 3 greetings) are dropped.
- `overlap.py --audit-sources` runs as a hard pre-counts and pre-training gate over the explicit `common.SOURCES` manifest (9 train files, 9 dev files, 26 test+dev TSVs):
  - **0** train lines sharing ≥10 chars in a row (0 of 9,002 items).
  - **0** train lines matching ≥6-char normalized clause targets (0 of 4,435 targets).
  - **0** train lines matching any of the 678,913 held-out dev+test paragraphs across all 9 sources.
  - **0** dev lines matching any of the 318,541 held-out test paragraphs across all 9 sources.

## Final artifact provenance & checksums (`ja-r1`)

> **Provenance note:** `train.0..5.{bin,wb}`, `corpus-counts.tsv`, and `tokenizer.model` were built from the 9 audited sources below (0/0 train & dev leaks verified across all sources, and `dev.0.{bin,wb}` stripped of held-out `test` paragraphs) and used to train the `SebType-Next` 0.5.0 Japanese model (`engines/sebtype-lm/japanese.sblm`).

- **Train corpus:** 26,832,858 unique train lines across 9 manifest sources (verified healthy everyday counts: `おはようございます` 255 lines, `ありがとうございます` 764, `よろしくお願いします` 306, `コンピューター` 10,907, `プログラマー` 2,968, `トランプ大統領` 600).
- **Train-split lexicon counts (`corpus-counts.tsv`, published strictly after `overlap.py --audit-sources`):** 221,402,638 bytes, 1,047,876 `U<TAB>reading<TAB>surface<TAB>count` unigrams + 9,196,859 `B<TAB>w1<TAB>w2<TAB>count` bigrams, SHA-256 `f448d3133586a64abbb71dc943264e2e5666d3ddb6852cd95191fca027fdf882`.
- **Tokenizer (`tokenizer.model`):** 5,500-piece SentencePiece `char` model (99.98 % coverage), SHA-256 `03017b5312ef9dfa0f0e67fbfbcc0804ab3c248d8c56f5a6d163f8ad15a76cf3`.
- **Packed shards (`dev.0` = 0.035B tokens; `train.0..5` = 6 × 0.994B = 5.96B tokens):**
  - `dev.0.bin` / `dev.0.wb`: `ca2ed3f7136ade7cf032c9a693f8c3758fd052c108b06c7bf0e05917c074cfb3` / `05bae2c1aafe81a253b2bab52ec3044d1956be91b4b099091d83e34aecf9225b`
  - `train.0.bin` / `train.0.wb`: `1b9cf47c26dbe18fea2f679cc63b5a142922879916be15ac0c7575176ae9f58c` / `4ff629ac89271609ed2fe31ba8793e12108197ab28c7442e815d60f32ee5ce62`
  - `train.1.bin` / `train.1.wb`: `a12e2966303930a142d79220348f3dfca6b8e2e6a530d8ae4b8360658cddc8e2` / `5aa1607b5d4e1e67349f7b1cb89162a0fb18c2dc87afd94d42da712bb35a7d1f`
  - `train.2.bin` / `train.2.wb`: `fff4a443424496c5d3d13e3c7f0218ac0eb19782619897ddc36d01ee6e985193` / `99d5b82276fe1c388fdede1f7cab22788c079d0dcd7f75791667bac5d1dac616`
  - `train.3.bin` / `train.3.wb`: `2e27b339b9da77f2b3fc453e130c8f70c0e1f6eb94c67c8f62b7d9bcdcdb1bbb` / `92ba44e6d9e93b9bd2ea1085dd5b14ddb1d78478837c89e38819cfe0f9b13bed`
  - `train.4.bin` / `train.4.wb`: `425df6c9e556a9bb543a5429246005810f2adb3fba4f5388b4b2f458d2d98d3b` / `7ac1a51f3596f1bd92566fcf7cb3f9ccc9fd655de2a9eaecf2c4bae5de3250c6`
  - `train.5.bin` / `train.5.wb`: `8755f7d074f04a21be0f57bcc4425fc3acb3e34c9d0f516f856ed2f49ad91674` / `0ab11047fb527b79e07045380f65a1724b25ae8d69390dd49cf58e3e7d24a9d6`
- **PyTorch checkpoint (`ckpt/ja-r1/model.safetensors`):** SHA-256 `7215e3547909f6f5a8447855ef910944dd75909924f2f844bbd9cafe2e80dd78`.
- **Exported `.sblm` (`engines/sebtype-lm/japanese.sblm`, `SebType-Next` 0.5.0 + #815 continual FT):** 49,499,648 bytes (`Q4_0_4x8` body + `Q4_0` N-gram + `Q8_0` tied embeddings), SHA-256 `115cdbfdfe5f38037f8db67d40a883c5995f07aead83359fe9969cf3d00c286e` (`ja-r1` 6.68B + 1.0B continual FT 50/50 long-context + replay from the same `ja-r1` sources; zero new external sources added).

## Model licence

The trained model (`engines/sebtype-lm/japanese.sblm`) is licensed under **CC BY-SA 4.0** (matching `engines/sebtype-lm/chinese.sblm` and `engines/sebtype-lm/english.sblm`) because share-alike Wikimedia sources contribute to training. All scripts in `tools/japanese-lm/` and `engines/sebtype-lm/ja_lm.{h,cpp}` are **Apache-2.0**.
