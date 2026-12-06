# License

## Project License

`:native`, the phone's native library (#191, #564): SebType's own files (build.gradle, build-mozc.sh,
src/main/cpp/CMakeLists.txt, src/main/cpp/cmake/protobuf.cmake, src/main/cpp/opencc_stub/opencc.h,
src/main/cpp/sebtype_jni.cpp and src/main/java/) are under the Apache License 2.0 in ../../LICENSE-SebType.
src/main/cpp/cmake/Helper.cmake is from RimeJni's build scripts with SebType's changes, under RimeJni's
[MIT License](src/main/cpp/cmake/LICENSE).
It links core/ (../../core, including SebType's own zero-GPL Pinyin engine) and Mozc's libmozc.so, built from
../../engines/mozc under Mozc's licence (BSD-3-Clause). English (stage 4) builds in AOSP LatinIME's decoder
(../../engines/latinime, Apache-2.0) and llama.cpp (MIT), which ../../engines/sebtype-lm/fetch-llama.sh
fetches at build time.

## Third-party License

`src/main/assets/licenses` holds third-party native license texts; `android/native/build.gradle`'s
`copyNativeLicences` task packages only the 8 files below into the Android APK (additional Rime dependency
licenses remain in that directory temporarily because `linux/sebtype.spec` and `pc/windows/rime/build.ps1`
still copy them until librime is removed on Linux and Windows).

### Files

| Library | License File | License Type |
|---------|--------------|--------------|
| Protobuf (protobuf-lite 3.21.12) | [Protobuf-LICENSE.txt](src/main/assets/licenses/Protobuf-LICENSE.txt) | BSD-3-Clause |
| llama.cpp | [Llama.cpp-LICENSE.txt](src/main/assets/licenses/Llama.cpp-LICENSE.txt) | MIT |
| AOSP LatinIME's decoder | [AOSP-LatinIME-LICENSE.txt](src/main/assets/licenses/AOSP-LatinIME-LICENSE.txt) | Apache-2.0 |
| utf8_range (in Mozc's Protocol Buffers 34.1) | [Utf8-range-LICENSE.txt](src/main/assets/licenses/Utf8-range-LICENSE.txt) | MIT |
| llamafile's sgemm (in ggml) | [Llamafile-sgemm-LICENSE.txt](src/main/assets/licenses/Llamafile-sgemm-LICENSE.txt) | MIT |
| YaRN (in ggml) | [YaRN-LICENSE.txt](src/main/assets/licenses/YaRN-LICENSE.txt) | MIT |
| Japanese Usage Dictionary (in Mozc's dictionary) | [Japanese-usage-dictionary-LICENSE.txt](src/main/assets/licenses/Japanese-usage-dictionary-LICENSE.txt) | BSD-2-Clause |
| Japan Post postal codes (in Mozc's dictionary) | [Japan-Post-zipcode-NOTICE.txt](src/main/assets/licenses/Japan-Post-zipcode-NOTICE.txt) | no copyright claimed |

The app adds the texts the repository already holds (android/app/build.gradle's `copyLicences`), including
the Chinese binary lexicon notice (`data/chinese/LICENSE` and `data/chinese/SOURCE.txt`).
