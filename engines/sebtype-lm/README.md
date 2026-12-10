# SebType's models and their loaders

- `sebtype_lm.h`, `sebtype_lm.cpp`: the loader on llama.cpp (MIT, fetched at a pinned commit by
  `fetch-llama.sh`), SebType's own code under the Apache License 2.0.
- `bench/bench.sh`: how long the next words take after an empty field and after 20,000 characters, and how
  often the next word is predicted with each context window (#359).
- `bench/zh-keys.sh`: the Chinese model's jobs per key on a phone, timed on its big and little cores, with the
  app's llama.cpp build (#264, [results](../../docs/perf/2026-11-19-chinese-model.md)).
- `english.gguf`: the model, trained by [tools/english-lm](../../tools/english-lm/README.md) (release r2, #236),
  quantised to Q8_0 (#406), 38,305,184 bytes, sha256 `58b90c6c60a96cdb69ba5d4a38d0a6a6c20bd22018fc02565d9c284ceb67beec`. It is
  licensed under CC BY-SA 4.0 (Decisions 6 of [the plan](../../docs/plans/android-own-keyboard.md)), with its
  training sources credited in [NOTICE](../../NOTICE) and listed in
  [SOURCES.md](../../tools/english-lm/SOURCES.md).

- `zh_lm.h`, `zh_lm.cpp`: the Chinese model's loader (#259, #264), SebType's own code under the Apache License 2.0.
- `chinese.gguf`: the Chinese model, trained by [tools/chinese-lm](../../tools/chinese-lm/README.md) (release
  r13, avg3 of steps 13,500 / 15,000 / 15,258, #620, #638, #572), 17,123,328 bytes, sha256 `5e58a0a19e23255b8fc1ab767aa3d2d43eb5948116d2e705fc1b6541f2aa92f5`.
  CC BY-SA 4.0 too, as part of its text is share-alike, with its sources credited in [NOTICE](../../NOTICE)
  and listed in [SOURCES.md](../../tools/chinese-lm/SOURCES.md). `core/src/chinese.cpp` runs it around Rime;
  the Chinese harness (`android/test/chinese-lm/run.sh`) measures it.

The models are committed, not fetched, so that builds work offline and with no release to host it (releases are
held until stage 6). A new model replaces the file, and this README's size and hash, in the PR that shows it
passes its harness (`android/test/english/run.sh`, `android/test/chinese-lm/run.sh`).

`core/src/english.cpp` runs it behind `core/`: SebType's own English decoder (`core/src/en_*.cpp`) finds
the candidates, and the model ranks them, decides what a space corrects and predicts the next words.
