# License

## Project License

`:native`, the phone's native library (#191, #564, #565, #789, #870): SebType's own files (`build.gradle`,
`src/main/java/`, and `../../crates/sebtype-jni/`) are under the Apache License 2.0 in `../../LICENSE-SebType`.
It links SebType's zero-external-dependency pure-Rust crates (`sebtype-core`, `sebtype-pinyin`,
`sebtype-japanese`, `sebtype-english`, and `sebtype-lm`, Apache-2.0).

## Third-party Native Dependencies

None — `libsebtype.so` links zero third-party native libraries or Rust crates beyond the Rust standard
library and Android system libraries (`liblog`, plus dynamic `dlsym` lookup of `libandroid` for ATrace).

The app bundles the dictionary and corpus notices from the repository (`android/app/build.gradle`'s
`copyLicences`), including the Chinese and Japanese binary lexicon notices (`data/chinese/LICENSE`,
`data/chinese/SOURCE.txt`, `data/japanese/LICENSE`, and `data/japanese/SOURCE.txt`) and `NOTICE`.
