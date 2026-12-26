# shellcheck shell=bash
# SebType's Linux package: the standalone input method daemon (/usr/bin/sebtype-im, #190, #789) over SebType's
# core with zero-GPL Pinyin/Wubi 86 and Japanese engines in it, packaged by sebtype.spec (build.sh). Sourced
# by the build scripts, pc/linux/setup-ime.sh and the tests. Bump SEBTYPE_RPM_RELEASE when what build.sh packs
# (SEBTYPE_SOURCES) changes. A release carries the sebtype RPM (#421) with sebtype-im, the Configurator,
# the Chinese and Japanese dictionaries/models, and setup's user part, so a PC updates without a checkout.
# SebType's version, the phone's and Windows' too (VERSION, #420).
SEBTYPE_VERSION=$(<"$(dirname "${BASH_SOURCE[0]}")/../VERSION")
SEBTYPE_RPM_RELEASE=12.fc44
SEBTYPE_RPM=sebtype-$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE.x86_64.rpm
SEBTYPE_LINUX_SETUP=SebType-setup-$SEBTYPE_VERSION-linux-x86_64.sh
# CACHE: the folder of SebType's build caches and pinned tools, which every worktree on the machine shares:
# ~/scratch/SebType/cache. On yanglab16 a checkout in a T3 Code project (~/t3-apps/<project>/, a capped
# disk image on the local SSD) keeps everything in SEBTYPE_PROJECT instead (#592): nothing of SebType's may
# go to the system disk, and there the builds' files count against the cap and don't go over the NAS. So
# podman's storage (the sebtype-bazel volume included) is the project's too, set here rather than taken
# from the shell, which a tmux job or a non-interactive shell may not have set up. The language models'
# data (tools/*-lm) stays in ~/scratch/SebType/cache on the NAS. Here because this file goes everywhere the
# builds do: the RPM's sources and the installed setup.
if [[ ${SEBTYPE_HOST:-$(uname -n)} == yanglab16* &&
      $(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P) =~ ^($HOME/t3-apps/[^/]+)/ ]]; then
  SEBTYPE_PROJECT=${BASH_REMATCH[1]}
  CACHE=$SEBTYPE_PROJECT/cache/sebtype
  export XDG_CACHE_HOME=$SEBTYPE_PROJECT/cache CONTAINERS_STORAGE_CONF=$SEBTYPE_PROJECT/cache/containers-storage.conf
  # The build container has neither the file nor podman.
  if [[ ! -f $CONTAINERS_STORAGE_CONF && ! -f /run/.containerenv ]]; then
    mkdir -p "$SEBTYPE_PROJECT/cache/containers"
    printf '[storage]\ndriver = "overlay"\ngraphroot = "%s"\n' "$SEBTYPE_PROJECT/cache/containers" > "$CONTAINERS_STORAGE_CONF"
  fi
else
  CACHE=$HOME/scratch/SebType/cache
fi
SEBTYPE_CACHE=$CACHE/sebtype
# What build.sh packs: SEBTYPE_SOURCES as sebtype.tar.gz. The Configurator takes the sync client and the
# phone's pig and font; sebtype-im is pure Rust in crates/sebtype-linux-im (sebtype-core, sebtype-pinyin,
# sebtype-wubi, sebtype-japanese, sebtype-lm; zero third-party crates) with 中文 zh.dict / wb86.dict +
# chinese.sblm (#495, #564, #738, #790) and 日本語 ja.dict + japanese.sblm (#565).
SEBTYPE_SOURCES=(VERSION Cargo.toml Cargo.lock linux pc/icons pc/linux/setup-ime.sh pc/configurator
  crates/sebtype-android-settings/Cargo.toml crates/sebtype-android-settings/src
  crates/sebtype-android-test/Cargo.toml crates/sebtype-android-test/src
  crates/sebtype-bench/Cargo.toml crates/sebtype-bench/src
  crates/sebtype-client/Cargo.toml crates/sebtype-client/build.rs crates/sebtype-client/src
  crates/sebtype-core/Cargo.toml crates/sebtype-core/src
  crates/sebtype-data/Cargo.toml crates/sebtype-data/src
  crates/sebtype-english/Cargo.toml crates/sebtype-english/src
  crates/sebtype-ime-core/Cargo.toml crates/sebtype-ime-core/src
  crates/sebtype-japanese/Cargo.toml crates/sebtype-japanese/src
  crates/sebtype-jni/Cargo.toml crates/sebtype-jni/src
  crates/sebtype-linux-im/Cargo.toml crates/sebtype-linux-im/build.rs crates/sebtype-linux-im/src crates/sebtype-linux-im/tests
  crates/sebtype-lm/Cargo.toml crates/sebtype-lm/src
  crates/sebtype-pinyin/Cargo.toml crates/sebtype-pinyin/src
  crates/sebtype-tools/Cargo.toml crates/sebtype-tools/src
  crates/sebtype-ui/Cargo.toml crates/sebtype-ui/build.rs crates/sebtype-ui/src crates/sebtype-ui/assets crates/sebtype-ui/examples
  crates/sebtype-win-server/Cargo.toml crates/sebtype-win-server/src
  crates/sebtype-win-tip/Cargo.toml crates/sebtype-win-tip/src
  crates/sebtype-win-tip/dll/Cargo.toml crates/sebtype-win-tip/dll/build.rs crates/sebtype-win-tip/dll/sebtype.def crates/sebtype-win-tip/dll/src
  crates/sebtype-win-tip/en-dll/Cargo.toml crates/sebtype-win-tip/en-dll/build.rs crates/sebtype-win-tip/en-dll/sebtype-en.def crates/sebtype-win-tip/en-dll/src
  crates/sebtype-wubi/Cargo.toml crates/sebtype-wubi/src
  sync-server/Cargo.toml sync-server/src android/app/src/main/res/mipmap-xxxhdpi/ic_launcher_round.png
  android/app/src/main/res/font/sebtype_nunito_extrabold.ttf
  windows/data/sebtype-logo.png
  data/chinese/zh.dict data/chinese/LICENSE data/wubi/wb86.dict data/wubi/LICENSE
  data/japanese/ja.dict data/japanese/LICENSE data/japanese/SOURCE.txt
  engines/sebtype-lm/chinese.sblm engines/sebtype-lm/japanese.sblm)
# The files in SEBTYPE_SOURCES' folders that no build reads, left out of the packed sources and so of the keys:
# a change to a test doesn't rebuild the RPM (#578).
SEBTYPE_NOT_BUILT=(pc/configurator/test.sh
  pc/configurator/build.sh linux/test-rpms.sh linux/test-parallel-build.sh)

# fedora:44 as of 2026-11-09; its packages are what the builds link against.
BUILD_IMAGE=registry.fedoraproject.org/fedora@sha256:a90c26f38ee1fb33444bbec8b598d8cc9aec7cc6455f8163df7d050e5d073a4f

# cargo-about, which writes the licences of the Configurator's crates (#548): the release's Linux binary.
# Name, URL, sha256; configurator.yml pins its Windows binary.
CARGO_ABOUT=(cargo-about https://github.com/EmbarkStudios/cargo-about/releases/download/0.9.3/cargo-about-0.9.3-x86_64-unknown-linux-musl.tar.gz
  3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4)

# fetch_url URL FILE: URL into FILE, capped at 35 MB/s like every download (tools/check-downloads.py). A
# failure that may pass is tried again, 4 times 10 s apart: no answer or a dropped connection, a 5xx, 408, 429,
# or a status outside HTTP's, like the 618 GitHub's downloads gave CI now and then (#708), which curl's
# --retry doesn't count. Another 4xx fails at once. A failure names the URL.
fetch_url() {
  local try code
  for try in 1 2 3 4 5; do
    code=$(curl --limit-rate 35M -sSfL -w '%{response_code}' -o "$2" "$1") && return
    if [[ $code == 4?? && $code != 408 && $code != 429 ]] || ((try == 5)); then
      echo "download failed: $1 (HTTP $code)" >&2
      return 1
    fi
    echo "download failed: $1 (HTTP $code), trying again in 10 s" >&2
    sleep 10
  done
}

# sources_key <path>...: a hash of those paths of the tree as they are now, committed or not (new and deleted
# files too), but not what git ignores. git hashes the files into a copy of the tree's index, so it reads again
# only the files changed since the index was written.
sources_key() {
  local root index rc
  root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
  index=$(git -C "$root" rev-parse --path-format=absolute --git-path index)
  cp "$index" "$index.sebtype-key.$$" &&
    GIT_INDEX_FILE=$index.sebtype-key.$$ git -C "$root" add -- "$@" &&
    GIT_INDEX_FILE=$index.sebtype-key.$$ git -C "$root" ls-files -s -- "$@" | sha256sum | head -c 12
  rc=$?
  rm -f "$index.sebtype-key.$$"
  return $rc
}
sebtype_key() { sources_key "${SEBTYPE_SOURCES[@]}" "${SEBTYPE_NOT_BUILT[@]/#/:(exclude)}"; } # what build.sh packs
# configurator_sources <root>: a hash of the files the Configurator is built from under <root>, a checkout or
# the spec's unpacked sources. The spec builds it in, and Cargo rebuilds when it changes: the packed sources'
# times are all 0, so Cargo's own check by time would keep an older build (#423). linux/test-rpms.sh compares
# it with the checkout's.
configurator_sources() {
  local p skip=()
  for p in "${SEBTYPE_NOT_BUILT[@]}"; do skip+=(-path "$p" -o); done
  (cd "$1" && find VERSION Cargo.toml Cargo.lock crates/sebtype-client crates/sebtype-ui pc/configurator android/app/src/main/res/mipmap-xxxhdpi/ic_launcher_round.png \
    \( "${skip[@]}" -path pc/configurator/target -o -path target \) -prune -o -type f -print0 |
    LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum | head -c 16)
}
# Per-component cache keys for linux/build.sh, linux/sebtype.spec and .github/workflows/linux-rpm.yml (#727).
# Each hashes only the inputs that affect that component (using paths relative to the repo root so worktrees
# and CI produce the same key), its full build recipe block from linux/sebtype.spec, and sebtype_builder_hash
# (capturing BUILD_IMAGE and BuildRequires so a rebuilt toolchain invalidates compiled components).
_sebtype_spec_recipe() {
  local root=$1 name=$2 out
  out=$(awk -v s="# --- recipe: $name ---" -v e="# --- end: $name ---" \
    '$0 == s { on = 1; found = 1 } on { print } $0 == e { on = 0 } END { exit !found }' \
    "$root/linux/sebtype.spec") || {
    echo "sebtype_spec_recipe: missing recipe block '$name' in linux/sebtype.spec" >&2
    return 1
  }
  printf '%s\n' "$out"
}
sebtype_builder_hash() {
  local root
  root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
  {
    printf '%s\n' "$BUILD_IMAGE" "rpm-build dnf5-command(builddep) v1"
    grep -E '^BuildRequires:' "$root/linux/sebtype.spec"
  } | sha256sum | head -c 12
}
sebtype_configurator_hash() {
  local root
  root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
  {
    printf '%s\n' "configurator-v1" "$(sebtype_builder_hash)"
    _sebtype_spec_recipe "$root" configurator
    configurator_sources "$root"
    printf '\n'
  } | sha256sum | head -c 16
}
sebtype_configurator_license_hash() {
  local root
  root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
  {
    printf '%s\n' "configurator-license-v1" "$(sebtype_builder_hash)" "${CARGO_ABOUT[*]}"
    _sebtype_spec_recipe "$root" configurator-license
    (cd "$root" && sha256sum Cargo.toml Cargo.lock crates/sebtype-client/Cargo.toml crates/sebtype-ui/Cargo.toml crates/sebtype-ui/assets/fonts/OFL-*.txt pc/configurator/Cargo.toml pc/configurator/about.toml pc/configurator/about.hbs)
  } | sha256sum | head -c 16
}
sebtype_configurator_deps_hash() {
  local root
  root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
  {
    printf '%s\n' "configurator-deps-v1" "$(sebtype_builder_hash)"
    _sebtype_spec_recipe "$root" configurator
    (cd "$root" && sha256sum Cargo.toml Cargo.lock crates/sebtype-client/Cargo.toml crates/sebtype-ui/Cargo.toml pc/configurator/Cargo.toml)
  } | sha256sum | head -c 16
}
# sebtype_rpm <key>: the cached RPM built from sources with that key (#326): two trees on different code
# never share one, and a tree whose sources haven't changed reuses its own.
sebtype_rpm() { echo "$SEBTYPE_CACHE/sebtype-$SEBTYPE_VERSION-$SEBTYPE_RPM_RELEASE.$1.x86_64.rpm"; }
# sebtype_unpack <dir>: this tree's RPM (built first if it isn't cached) unpacked into <dir>, for running
# sebtype-im uninstalled with sebtype_run's prefix, or with sebtype_env's variables.
sebtype_unpack() {
  local key rpm
  key=$(sebtype_key) || return 1
  rpm=$(sebtype_rpm "$key")
  # Marked in use before the check, so build.sh's cleanup of RPMs no tree used for two weeks can't take it
  # between the check and the unpack; -c never leaves an empty file in its place.
  touch -c "$rpm"
  [[ -f $rpm ]] || SEBTYPE_SOURCES_KEY=$key "$(dirname "${BASH_SOURCE[0]}")/build.sh" >/dev/null || return 1
  rm -rf "$1"; mkdir -p "$1"
  # Drained after cpio's trailer so rpm2cpio doesn't die of SIGPIPE under pipefail.
  rpm2cpio "$rpm" | (cd "$1" && cpio -idm --quiet; s=$?; cat >/dev/null; exit $s)
}
sebtype_env() { # <dir>: sebtype-im finds its binary and data there before the system's
  echo "SEBTYPE_IM=$1/usr/bin/sebtype-im" "XDG_DATA_DIRS=$1/usr/share:/usr/share"
}
# sebtype_run <dir>: the command prefix that runs sebtype-im as if the RPM were installed.
sebtype_run() {
  echo "env $(sebtype_env "$1")"
}
