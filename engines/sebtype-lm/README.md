# SebType's models and `sebtype-rt` inference runtime

- `rt/`: `sebtype-rt`, SebType's zero-external-dependency C++20/SIMD inference runtime (Apache-2.0, #789, #790)
  with runtime-dispatched AVX2+FMA+F16C, ARMv8.2-A+dotprod, ARM64 NEON, and portable scalar kernels, zero-copy
  mmap loading (including direct APK slice offsets), and parent-indexed KV-tree arenas.
- `sebtype_lm.h`, `sebtype_lm.cpp`: the English model loader on `sebtype-rt` (Apache-2.0).
- `zh_lm.h`, `zh_lm.cpp`: the Chinese model loader on `sebtype-rt` (#259, #264, #790, Apache-2.0).
- `ja_lm.h`, `ja_lm.cpp`: the Japanese model loader on `sebtype-rt` (#565, #790, Apache-2.0).
- `bench/bench.sh`: how long English next words take after an empty field and after 20,000 characters, and how
  often the next word is predicted with each context window (#359).
- `bench/zh-keys.sh`: the Chinese model's jobs per key on a phone, timed on its big and little cores (#264).

## Shipped `SebType-Next` `.sblm` models (0.5.0, CC BY-SA 4.0)

All three models use the `SebType-Next` Option 1A architecture (`16L`, GQA with `n_kv=2`, `head_dim=64`, QK-Norm,
RoPE `theta=10000.0`, RMSNorm `eps=1e-5`, Canon causal depthwise `Conv1d(k=4)`, SwiGLU, tied `Q8_0` `tok_emb`,
`Q4_0_4x8` 2D linear weights, `1M×32` `Q4_0` multi-order 2/3/4-gram hash memory, `context=512`), trained with
Muon + WSD + final-15% `Q4_0`/`Q8_0` QAT + `avg3` checkpoint averaging, and exported with
`tools/sebtype-lm/export_sblm.py`.

- `english.sblm`: `16L / d=640 / ffn=1792 / H=10 / KV=2`, `vocab=16,384` (BPE, `en-r7`: 10.00B tokens from scratch, 85% `r5e` + 15% `data-long-r7`, `--span-loss-weight 1.25` + primary-only `--mask-isolated-eos`, `avg3` at `0.96/0.98/1.0`, seed `82620`, #826; note `en-r7` trained before `train_sblm.py` preserved unmasked `</s>` for 2-word span detection, so only the first target word was upweighted),
  70,665,920 bytes (67.39 MiB), sha256 `dec13c6181be2b53f61433185ed84eab6c6ea08763ba83520ea1d5037c3499d2`.
  Licensed under CC BY-SA 4.0; training sources credited in [NOTICE](../../NOTICE) and listed in
  [tools/english-lm/SOURCES.md](../../tools/english-lm/SOURCES.md).
- `chinese.sblm`: `16L / d=512 / ffn=1536 / H=8 / KV=2`, `vocab=6,587` (char, `zh-soup30`: `0.30 × v0.5.0 + 0.40 × zh-ft3a + 0.30 × zh-ft3b` WiSE-FT linear soup from `v0.5.0` [3.51B `r13b`], where `zh-ft3a` is 150M tok / 286 steps and `zh-ft3b` is 250M tok / 476 steps continual FT on `50% r14d + 50% r13b`, `--span-loss-weight 1.25`, `--no-mtp`, `decay=0.40`, `qat=0.40`, `avg3 [0.80,0.90,1.0]`, seeds `82631`/`82632`, zero new external data sources, #826),
  50,107,328 bytes (47.79 MiB), sha256 `8e22c7ff0edc4fdc1a8c7e1717352f8332d5b8a602d5501a9dbe808b2096c0f3`.
  Licensed under CC BY-SA 4.0; training sources credited in [NOTICE](../../NOTICE) and listed in
  [tools/chinese-lm/SOURCES.md](../../tools/chinese-lm/SOURCES.md).
- `japanese.sblm`: `16L / d=512 / ffn=1536 / H=8 / KV=2`, `vocab=5,500` (char, `ja-r1` 6.68B + 1.0B continual FT 50/50 long-context + replay, #815),
  49,499,648 bytes (47.21 MiB), sha256 `115cdbfdfe5f38037f8db67d40a883c5995f07aead83359fe9969cf3d00c286e`.
  Licensed under CC BY-SA 4.0; training sources credited in [NOTICE](../../NOTICE) and listed in
  [tools/japanese-lm/SOURCES.md](../../tools/japanese-lm/SOURCES.md).

The models are committed directly so builds work offline. A new model replaces its `.sblm` file, and this
README's size and hash, in the PR that verifies its downstream C++ harness
(`android/test/english/run.sh`, `android/test/chinese-lm/run.sh`, `android/test/japanese-lm/run.sh`).

`core/src/english.cpp`, `core/src/chinese.cpp`, and `core/src/japanese_model.cpp` wrap SebType's native
C++20 decoders with these models behind `core/`.
