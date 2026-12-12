# License

## Project License

`:native`, the phone's native library (#191, #564, #565, #789): SebType's own files (`build.gradle`,
`src/main/cpp/CMakeLists.txt`, `src/main/cpp/sebtype_jni.cpp`, and `src/main/java/`) are under the Apache
License 2.0 in `../../LICENSE-SebType`. It links `core/` (`../../core`, including SebType's own zero-GPL
Chinese Pinyin engine, Japanese KanaKanjiEngine, and native English decoder) and `sebtype-rt`
(`../../engines/sebtype-lm/rt`, SebType's zero-external-dependency C++20/SIMD inference runtime, Apache-2.0).

## Third-party Native Dependencies

None — `libsebtype.so` links zero third-party native libraries beyond the Android NDK C++ standard library
and system libraries (`liblog`, `libandroid`).

The app bundles the dictionary and corpus notices from the repository (`android/app/build.gradle`'s
`copyLicences`), including the Chinese and Japanese binary lexicon notices (`data/chinese/LICENSE`,
`data/chinese/SOURCE.txt`, `data/japanese/LICENSE`, and `data/japanese/SOURCE.txt`) and `NOTICE`.
