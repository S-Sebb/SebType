# License

## Project License

`:native`, the phone's native library (#191, #564, #565): SebType's own files (build.gradle,
src/main/cpp/CMakeLists.txt, src/main/cpp/opencc_stub/opencc.h, src/main/cpp/sebtype_jni.cpp and
src/main/java/) are under the Apache License 2.0 in ../../LICENSE-SebType.
It links core/ (../../core, including SebType's own zero-GPL Chinese Pinyin engine and Japanese
KanaKanjiEngine), AOSP LatinIME's decoder (../../engines/latinime, Apache-2.0), and llama.cpp (MIT), which
../../engines/sebtype-lm/fetch-llama.sh fetches at build time.

## Third-party License

`src/main/assets/licenses` holds third-party native license texts; `android/native/build.gradle`'s
`copyNativeLicences` task packages the 4 files below into the Android APK (Marisa-trie, OpenCC, Protobuf,
RapidJSON, and Utf8-range remain alongside them while `linux/sebtype.spec` still copies them).

### Files

| Library | License File | License Type |
|---------|--------------|--------------|
| llama.cpp | [Llama.cpp-LICENSE.txt](src/main/assets/licenses/Llama.cpp-LICENSE.txt) | MIT |
| AOSP LatinIME's decoder | [AOSP-LatinIME-LICENSE.txt](src/main/assets/licenses/AOSP-LatinIME-LICENSE.txt) | Apache-2.0 |
| llamafile's sgemm (in ggml) | [Llamafile-sgemm-LICENSE.txt](src/main/assets/licenses/Llamafile-sgemm-LICENSE.txt) | MIT |
| YaRN (in ggml) | [YaRN-LICENSE.txt](src/main/assets/licenses/YaRN-LICENSE.txt) | MIT |

The app adds the texts the repository already holds (android/app/build.gradle's `copyLicences`), including
the Chinese and Japanese binary lexicon notices (`data/chinese/LICENSE`, `data/chinese/SOURCE.txt`,
`data/japanese/LICENSE`, and `data/japanese/SOURCE.txt`).
