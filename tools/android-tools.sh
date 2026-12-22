#!/usr/bin/env bash
# Installs the Android build's tools, pinned, into the cache (linux/versions.sh): on yanglab16 (#225),
# the JDK nobara-pc builds with, the Android SDK/NDK packages, sccache, and the pinned Rust Android
# toolchain; with --rust-only (used on every other Linux host), installs only the pinned Rust Android
# toolchain. tools/lib.sh points the build at them there. Does nothing for a tool already installed.
set -euo pipefail
source "$(dirname "$0")/lib.sh"
mkdir -p "$CACHE" && cd "$CACHE"

rust_only=0
[[ ${1:-} != --rust-only ]] || rust_only=1

fetch() { # url sha256 file
  [[ -f $3 ]] && return
  curl --limit-rate 35M -sfL --retry 3 -o "$3.part" "$1"
  echo "$2  $3.part" | sha256sum -c --status || { echo "android-tools: checksum mismatch: $1" >&2; exit 1; }
  mv "$3.part" "$3"
}

if (( !rust_only )); then
  if [[ ! -x $JDK21/bin/javac ]]; then
    fetch https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13%2B9/OpenJDK21U-jdk_x64_linux_hotspot_21.0.13_9.tar.gz \
      d7f5d5cf865a2902b70ff549b97586a7d3f234e016f041ab447ea740c7d66d1c jdk.tar.gz
    mkdir -p "$(dirname "$JDK21")" && tar -xzf jdk.tar.gz -C "$(dirname "$JDK21")" && rm jdk.tar.gz
  fi

  if ! command -v sccache >/dev/null; then
    fetch https://github.com/mozilla/sccache/releases/download/v0.19.0/sccache-v0.19.0-x86_64-unknown-linux-musl.tar.gz \
      aa73c7270c997894038c0d8f0d297865f57569e1687883322bc431713d4bb9dd sccache.tar.gz
    mkdir -p bin && tar -xzf sccache.tar.gz -O --wildcards '*/sccache' > bin/sccache && chmod +x bin/sccache && rm sccache.tar.gz
  fi

  # Command-line tools 19: from 20 on, sdkmanager installs the Android CLI into ~/.android.
  sdkmanager=$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager
  if [[ ! -x $sdkmanager ]]; then
    fetch https://dl.google.com/android/repository/commandlinetools-linux-13114758_latest.zip \
      7ec965280a073311c339e571cd5de778b9975026cfcbe79f2b1cdcb1e15317ee cmdline-tools.zip
    mkdir -p "$ANDROID_HOME/cmdline-tools" && unzip -q cmdline-tools.zip -d "$ANDROID_HOME/cmdline-tools" &&
      mv "$ANDROID_HOME/cmdline-tools/cmdline-tools" "$ANDROID_HOME/cmdline-tools/latest" && rm cmdline-tools.zip
  fi
  # What android/build.sh uses; Gradle would fetch a missing one itself, but outside the build lock.
  packages=('platforms;android-35' 'build-tools;35.0.0' 'ndk;28.2.13676358')
  missing=()
  for p in "${packages[@]}"; do [[ -f $ANDROID_HOME/${p//;//}/source.properties ]] || missing+=("$p"); done
  if ((${#missing[@]})); then
    # sdkmanager writes its analytics settings to ~/.android whatever ANDROID_USER_HOME says.
    export JAVA_HOME=$JDK21 SDKMANAGER_OPTS="-Duser.home=$ANDROID_USER_HOME"
    { yes || :; } | "$sdkmanager" --licenses >/dev/null  # yes ends on SIGPIPE
    "$sdkmanager" --install "${missing[@]}" >/dev/null
  fi
fi

# Pinned Rust 1.100.1 toolchain with Android stdlib targets (aarch64-linux-android, x86_64-linux-android)
# for building crates/sebtype-jni -> libsebtype.so reproducibly (#870).
rust_ver=1.100.1
rust_dir=$CACHE/rust-android-$rust_ver
if [[ ! -x $rust_dir/bin/cargo || ! -d $rust_dir/lib/rustlib/aarch64-linux-android || ! -d $rust_dir/lib/rustlib/x86_64-linux-android ]]; then
  rust_tmp=$(mktemp -d "$CACHE/rust-android-$rust_ver.XXXXXX")
  trap 'rm -rf "$rust_tmp"' EXIT
  for spec in \
    "https://static.rust-lang.org/dist/2026-11-27/rustc-$rust_ver-x86_64-unknown-linux-gnu.tar.xz e8e8f0a79da23a7526aea34f2da59e96ea8f51e4ef5e5a3831f71f41e63a495e rustc-$rust_ver.tar.xz" \
    "https://static.rust-lang.org/dist/2026-11-27/cargo-$rust_ver-x86_64-unknown-linux-gnu.tar.xz f0a81f7ea2e3238e85fadb3b9f5bc03111ed368697a04dd350567f6ed836d638 cargo-$rust_ver.tar.xz" \
    "https://static.rust-lang.org/dist/2026-11-27/rust-std-$rust_ver-x86_64-unknown-linux-gnu.tar.xz 27c6ff8ce7d6a968dc98c74e0c214a92a1e7b61d7c2b027189040bc649a4bdc1 rust-std-host-$rust_ver.tar.xz" \
    "https://static.rust-lang.org/dist/2026-11-27/rust-std-$rust_ver-aarch64-linux-android.tar.xz d9daf1a486f35c2fa586ec6404c523bdbb45fc5de4bb491a7e5f8c0f6b798e64 rust-std-arm64-$rust_ver.tar.xz" \
    "https://static.rust-lang.org/dist/2026-11-27/rust-std-$rust_ver-x86_64-linux-android.tar.xz 2d102317b894f02d8624bec3905b17d7b6025e689b1cd8f697fa1eaedd7e84b5 rust-std-x64-$rust_ver.tar.xz"; do
    read -r url sha archive <<<"$spec"
    fetch "$url" "$sha" "$archive"
    unpack="$rust_tmp/unpack"
    rm -rf "$unpack" && mkdir -p "$unpack"
    tar -xJf "$archive" -C "$unpack"
    "$unpack"/*/install.sh --prefix="$rust_tmp/root" --disable-ldconfig >/dev/null
    rm -rf "$unpack" "$archive"
  done
  rm -rf "$rust_dir"
  mv -T "$rust_tmp/root" "$rust_dir"
  rm -rf "$rust_tmp"
  trap - EXIT
fi
