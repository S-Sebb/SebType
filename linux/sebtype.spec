# SebType's Linux input method (#190): one Fcitx5 add-on over SebType's core (core/, linux/), which hosts
# SebType's own zero-GPL 中文 Pinyin (#564), optional Wubi 86 (#738), and 日本語 KanaKanjiEngine (#565)
# (data/chinese/zh.dict, data/wubi/wb86.dict, data/japanese/ja.dict), with SebType's Chinese and Japanese
# models (core/src/chinese.cpp, core/src/japanese_model.cpp on llama.cpp, chinese.gguf, japanese.gguf).
# With it, what setup's user part installs into each account (#421), in %%{_libexecdir}/sebtype: setup itself
# (sebtype-setup) and the Configurator (pc/configurator), so a PC with this package needs no checkout or build tools.
# Static dependencies (versions.sh's SEBTYPE_DEPS: marisa, OpenCC) are built in (#540): the package
# needs no soname a Fedora release can drop, only glibc's, GCC's, Fcitx5's, libpng's and fontconfig's, so
# Fedora system upgrades go through cleanly.
# build.sh sets the version, release, and cache_root (which keeps the crates and cached components).

# Private add-on library: nothing else may link it.
%global __provides_exclude_from ^%{_libdir}/fcitx5/.*\\.so$

# Per-component cache hashes passed by build.sh (#727); defaults keep rpmspec queries working standalone.
%{!?deps_hash:%global deps_hash dev}
%{!?llama_hash:%global llama_hash dev}
%{!?configurator_hash:%global configurator_hash dev}
%{!?configurator_license_hash:%global configurator_license_hash dev}
%{!?timings_log:%global timings_log /work/sebtype-timings.log}

Name:           sebtype
Version:        %{sebtype_version}
Release:        %{sebtype_release}
Summary:        SebType: English, 中文 and 日本語 in one Fcitx5 input method
# SebType's code Apache-2.0; the tray LGPL-2.1-or-later (Fcitx5's); zh.dict CC-BY-SA-4.0 (data/chinese/LICENSE);
# wb86.dict LGPL-3.0-or-later (data/wubi/LICENSE); ja.dict CC-BY-SA-4.0 with Apache-2.0, BSD-3-Clause,
# mecab-ipadic, Public Domain, Unicode-3.0 upstream notices (data/japanese/LICENSE); llama.cpp MIT, the Chinese
# and Japanese models CC-BY-SA-4.0; static deps: marisa-trie BSD-2-Clause or LGPL-2.1-or-later (taken as
# BSD-2-Clause), OpenCC Apache-2.0, RapidJSON (in OpenCC) MIT; the Configurator's crates their own.
# Zero GPL-only code or data.
License:        MIT and LGPL-2.1-or-later and LGPL-3.0-or-later and BSD-3-Clause and (BSD-2-Clause or LGPL-2.1-or-later) and Unicode-3.0 and Public Domain and mecab-ipadic and Apache-2.0 and CC-BY-SA-4.0
URL:            https://github.com/S-Sebb/SebType

# versions.sh's SEBTYPE_SOURCES, packed by build.sh
Source0:        sebtype.tar.gz
# llama.cpp at engines/sebtype-lm/fetch-llama.sh's pin, packed by build.sh
Source1:        llama.tar.gz
# versions.sh's SEBTYPE_DEPS (marisa, opencc)
Source2:        marisa.tar.gz
Source3:        opencc.tar.gz
# versions.sh's CARGO_ABOUT
Source4:        cargo-about.tar.gz

BuildRequires:  gcc-c++
BuildRequires:  gcc
BuildRequires:  cmake
BuildRequires:  ninja-build
BuildRequires:  pkgconf-pkg-config
BuildRequires:  fcitx5-devel
# The tray's pixmaps (PNG) and standalone daemon's sd-event/sd-bus loop (#789)
BuildRequires:  pkgconfig(libpng)
BuildRequires:  systemd-devel
BuildRequires:  gtest-devel
BuildRequires:  python3
BuildRequires:  git-core
# The Configurator
BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  fontconfig-devel

Requires:       fcitx5
Requires:       fcitx5-data
# What setup's first step installs, so an update installs a new one with this package: Fcitx5's modules for
# XWayland and older apps.
Requires:       fcitx5-autostart fcitx5-qt fcitx5-qt5 fcitx5-qt6 fcitx5-gtk fcitx5-gtk2 fcitx5-gtk3 fcitx5-gtk4
# setup's user part
Requires:       python3
# The tray icons' folders; its file trigger updates hicolor's icon cache.
Requires:       hicolor-icon-theme

ExcludeArch:    ppc ppc64 sparcv9 sparc64 s390x %{ix86}

%description
SebType's input method: English, Chinese (Pinyin and optional Wubi 86) and Japanese in one Fcitx5
add-on, with SebType's tray menu.

%prep
t_prep=$SECONDS
%setup -q -c -n sebtype
for f in Marisa-trie OpenCC RapidJSON; do
  cp android/native/src/main/assets/licenses/$f-LICENSE.txt "$(tr A-Z a-z <<<"$f")-LICENSE"
done
cp data/chinese/LICENSE zh-dict-LICENSE
cp data/wubi/LICENSE wb86-dict-LICENSE
cp data/japanese/LICENSE ja-dict-LICENSE
cp data/japanese/SOURCE.txt ja-dict-SOURCE.txt
# Unpack third-party sources only for components whose cache entry in cache_root/components isn't ready.
llama_cache=%{cache_root}/components/llama/%{llama_hash}
if [[ ! ( -f $llama_cache/.ready && -s $llama_cache/lib/libllama.a && -s $llama_cache/lib/libggml.a \
      && -s $llama_cache/lib/libggml-cpu.a && -s $llama_cache/lib/libggml-base.a && -s $llama_cache/LICENSE ) ]]; then
  tar -xf %{SOURCE1}
fi
deps_cache=%{cache_root}/components/deps/%{deps_hash}
if [[ ! ( -f $deps_cache/.ready && -s $deps_cache/root/lib/libopencc.a && -s $deps_cache/root/lib/libmarisa.a ) ]]; then
  for d in marisa opencc; do
    mkdir -p "deps/$d" && tar -C "deps/$d" --no-same-owner --strip-components=1 -xf "%{_sourcedir}/$d.tar.gz"
  done
fi
cfg_lic_cache=%{cache_root}/components/configurator-license/%{configurator_license_hash}
if [[ ! ( -f $cfg_lic_cache/.ready && -s $cfg_lic_cache/configurator-crates-LICENSE ) ]]; then
  mkdir cargo-about && tar -C cargo-about --no-same-owner --strip-components=1 -xf %{SOURCE4}
fi
echo "phase prep: $((SECONDS - t_prep)) s" | tee -a "%{timings_log}"

%build
record_phase() { echo "phase $1: $2 s ($3)" | tee -a "%{timings_log}"; }
publish_component() {
  local tmp=$1 dest=$2
  touch "$tmp/.ready"
  if [[ ! -f $dest/.ready ]]; then
    rm -rf "$dest"
    mv -T "$tmp" "$dest"
  else
    rm -rf "$tmp"
  fi
}

# 1. SEBTYPE_DEPS (marisa, OpenCC), static and position-independent, into a cached prefix for the add-on
# (linux/CMakeLists.txt). Their own policies predate CMake 4; OpenCC takes marisa from there without DartsDict.
# --- recipe: deps ---
t=$SECONDS
deps_cache=%{cache_root}/components/deps/%{deps_hash}
if [[ -f $deps_cache/.ready && -s $deps_cache/root/lib/libopencc.a && -s $deps_cache/root/lib/libmarisa.a ]]; then
  touch -c "$deps_cache/.ready"
  root=$deps_cache/root
  record_phase SEBTYPE_DEPS $((SECONDS - t)) cached
else
  mkdir -p "$(dirname "$deps_cache")"
  tmp=$(mktemp -d "$(dirname "$deps_cache")/.tmp.%{deps_hash}.XXXXXX")
  root=$tmp/root
  mkdir -p "$root"/{bin,include,lib,share}
  ncpus=%{_smp_build_ncpus}
  build_dep() {
    local jobs=$1 d=$2; shift 2
    cmake -S "deps/$d" -B "deps/build/$d" -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$root" \
      -DCMAKE_INSTALL_LIBDIR=lib -DBUILD_SHARED_LIBS=OFF -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
      -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DBUILD_TESTING=OFF -DCMAKE_CXX_FLAGS="${CXXFLAGS-} -I$root/include ${cxxflags-}" \
      -DCMAKE_EXE_LINKER_FLAGS="-L$root/lib" "$@" >/dev/null &&
      ninja -C "deps/build/$d" -j "$jobs" install || { echo "build_dep $d failed" >&2; return 1; }
  }
  build_dep "$ncpus" marisa -DENABLE_TOOLS=OFF
  build_dep "$ncpus" opencc -DENABLE_DARTS=OFF -DUSE_SYSTEM_MARISA=ON -DLIBMARISA="$root/lib/libmarisa.a"
  publish_component "$tmp" "$deps_cache"
  root=$deps_cache/root
  record_phase SEBTYPE_DEPS $((SECONDS - t)) built
fi
# --- end: deps ---

# 2. llama.cpp static libs (AVX2/FMA/F16C, GGML_NATIVE=OFF) for SebType's Chinese and Japanese models (#495, #565).
# --- recipe: llama ---
t=$SECONDS
llama_cache=%{cache_root}/components/llama/%{llama_hash}
if [[ -f $llama_cache/.ready && -s $llama_cache/lib/libllama.a && -s $llama_cache/lib/libggml.a \
      && -s $llama_cache/lib/libggml-cpu.a && -s $llama_cache/lib/libggml-base.a && -s $llama_cache/LICENSE ]]; then
  touch -c "$llama_cache/.ready"
  cp "$llama_cache/LICENSE" llama.cpp-LICENSE
  record_phase llama $((SECONDS - t)) cached
else
  cmake -S llama -B llama-build -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON -DCMAKE_CXX_STANDARD=17 \
    -DCMAKE_ARCHIVE_OUTPUT_DIRECTORY="$PWD/llama-build/lib" \
    -DBUILD_SHARED_LIBS=OFF -DGGML_NATIVE=OFF -DGGML_OPENMP=OFF -DGGML_BACKEND_DL=OFF \
    -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_TOOLS=OFF -DLLAMA_BUILD_EXAMPLES=OFF \
    -DLLAMA_BUILD_SERVER=OFF -DLLAMA_BUILD_COMMON=OFF -DLLAMA_CURL=OFF >/dev/null
  ninja -C llama-build -j %{_smp_build_ncpus} llama
  mkdir -p "$(dirname "$llama_cache")"
  tmp=$(mktemp -d "$(dirname "$llama_cache")/.tmp.%{llama_hash}.XXXXXX")
  mkdir -p "$tmp/lib" "$tmp/include"
  cp llama-build/lib/libllama.a llama-build/lib/libggml.a llama-build/lib/libggml-cpu.a llama-build/lib/libggml-base.a "$tmp/lib/"
  cp llama/include/*.h llama/ggml/include/*.h "$tmp/include/"
  cp llama/LICENSE "$tmp/LICENSE"
  publish_component "$tmp" "$llama_cache"
  cp "$llama_cache/LICENSE" llama.cpp-LICENSE
  record_phase llama $((SECONDS - t)) built
fi
# --- end: llama ---

# 3. SebType core + Fcitx5 add-on + unit tests (Pinyin + Wubi 86 + Japanese + Chinese/Japanese models; zero librime/Mozc).
t=$SECONDS
cmake -S linux -B build -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=%{_prefix} \
  -DCMAKE_INSTALL_LIBDIR=%{_lib} \
  -DSEBTYPE_PINYIN=ON -DSEBTYPE_WUBI=ON -DSEBTYPE_JAPANESE=ON -DSEBTYPE_JAPANESE_MODEL=ON \
  -DSEBTYPE_LLAMA_DIR="$llama_cache" -DSEBTYPE_DEPS="$root"
ninja -C build -j %{_smp_build_ncpus}
record_phase sebtype $((SECONDS - t)) built

# 5. Rust Configurator binary (cached by configurator_sources + BUILD_IMAGE, including VERSION).
# The crates download once into cache_root; the build folder stays there too, so a rebuild compiles what changed.
# The sources' hash, built in (sebtype-configurator --sources), makes Cargo rebuild what changed: their times are 0.
# No debug info: build.sh packs none (debug_package is nil), and with it the fat-LTO link runs out of memory (#496).
# --- recipe: configurator ---
t=$SECONDS
cfg_cache=%{cache_root}/components/configurator/%{configurator_hash}
if [[ -f $cfg_cache/.ready && -x $cfg_cache/sebtype-configurator ]]; then
  touch -c "$cfg_cache/.ready"
  install -pm 755 "$cfg_cache/sebtype-configurator" sebtype-configurator
  record_phase configurator $((SECONDS - t)) cached
else
  RUSTFLAGS="${RUSTFLAGS:-} -Cdebuginfo=0" SEBTYPE_SOURCES=$(source linux/versions.sh && configurator_sources .) CARGO_HOME=%{cache_root}/cargo cargo build --release --locked --jobs %{_smp_build_ncpus} \
    --manifest-path pc/configurator/Cargo.toml --target-dir %{cache_root}/configurator-target
  mkdir -p "$(dirname "$cfg_cache")"
  tmp=$(mktemp -d "$(dirname "$cfg_cache")/.tmp.%{configurator_hash}.XXXXXX")
  install -pm 755 %{cache_root}/configurator-target/release/sebtype-configurator "$tmp/sebtype-configurator"
  publish_component "$tmp" "$cfg_cache"
  install -pm 755 "$cfg_cache/sebtype-configurator" sebtype-configurator
  record_phase configurator $((SECONDS - t)) built
fi
# --- end: configurator ---

# 6. The licences of the crates built into the Configurator (#548, pc/configurator/about.toml). cargo-about
# reads every platform's crates (cargo metadata), so those the build didn't need are fetched into the cache too.
# Verified against cargo tree before caching so a cache hit skips Cargo completely.
# --- recipe: configurator-license ---
t=$SECONDS
cfg_lic_cache=%{cache_root}/components/configurator-license/%{configurator_license_hash}
if [[ -f $cfg_lic_cache/.ready && -s $cfg_lic_cache/configurator-crates-LICENSE ]]; then
  touch -c "$cfg_lic_cache/.ready"
  cp "$cfg_lic_cache/configurator-crates-LICENSE" configurator-crates-LICENSE
  record_phase configurator-license $((SECONDS - t)) cached
else
  CARGO_HOME=%{cache_root}/cargo cargo fetch --locked --manifest-path pc/configurator/Cargo.toml
  CARGO_HOME=%{cache_root}/cargo cargo-about/cargo-about generate --frozen --fail --target x86_64-unknown-linux-gnu \
    --manifest-path pc/configurator/Cargo.toml -o configurator-crates-LICENSE pc/configurator/about.hbs
  # Every crate the Configurator links has its licence's text there (#548): the proc-macros' crates only run in
  # the build.
  tree=$(CARGO_HOME=%{cache_root}/cargo cargo tree --locked --offline --manifest-path pc/configurator/Cargo.toml \
    -e normal,no-proc-macro --target x86_64-unknown-linux-gnu --prefix none -f '{p}') || exit 1
  crates=$(sed -E 's/^([^ ]+) v([^ ]+).*/  \1 \2/' <<<"$tree" | sort -u | grep -v '^  sebtype-configurator ')
  [[ -n $crates ]] || { echo "cargo tree listed none of the Configurator's crates"; exit 1; }
  # grep's status 1: no crate is missing.
  missing=$(grep -vxFf configurator-crates-LICENSE <<<"$crates") || (($? == 1)) || exit 1
  [[ -z $missing ]] || { echo "the Configurator's crates without a licence text:"; echo "$missing"; exit 1; }
  mkdir -p "$(dirname "$cfg_lic_cache")"
  tmp=$(mktemp -d "$(dirname "$cfg_lic_cache")/.tmp.%{configurator_license_hash}.XXXXXX")
  cp configurator-crates-LICENSE "$tmp/configurator-crates-LICENSE"
  publish_component "$tmp" "$cfg_lic_cache"
  record_phase configurator-license $((SECONDS - t)) built
fi
# --- end: configurator-license ---

%check
t=$SECONDS
ctest --test-dir build --output-on-failure
[[ -s configurator-crates-LICENSE ]] || { echo "configurator-crates-LICENSE is missing or empty"; exit 1; }
echo "phase check: $((SECONDS - t)) s" | tee -a "%{timings_log}"

%install
t=$SECONDS
DESTDIR=%{buildroot} cmake --install build --component Unspecified
# setup's user part, run from here: it finds these beside it (pc/linux/setup-ime.sh), and SebType's version in
# versions.sh, which in the checkout reads it from VERSION.
d=%{buildroot}%{_libexecdir}/sebtype
install -Dpm 755 pc/linux/setup-ime.sh $d/setup-ime.sh
sed 's|^SEBTYPE_VERSION=.*|SEBTYPE_VERSION=%{version}|' linux/versions.sh > $d/versions.sh
install -pm 755 sebtype-configurator $d/
install -pm 644 android/app/src/main/res/mipmap-xxxhdpi/ic_launcher_round.png $d/sebtype-configurator.png
mkdir -p %{buildroot}%{_bindir}
ln -s ../libexec/sebtype/setup-ime.sh %{buildroot}%{_bindir}/sebtype-setup
echo "phase install: $((SECONDS - t)) s" | tee -a "%{timings_log}"

%files
%license llama.cpp-LICENSE marisa-trie-LICENSE opencc-LICENSE rapidjson-LICENSE
%license zh-dict-LICENSE wb86-dict-LICENSE ja-dict-LICENSE ja-dict-SOURCE.txt configurator-crates-LICENSE
%{_libdir}/fcitx5/sebtype.so
%{_datadir}/fcitx5/addon/sebtype.conf
%{_datadir}/sebtype/fcitx5/addon/notificationitem.conf
%{_datadir}/sebtype/tray
%{_datadir}/sebtype/chinese.gguf
%{_datadir}/sebtype/japanese.gguf
%{_datadir}/sebtype/zh.dict
%{_datadir}/sebtype/wb86.dict
%{_datadir}/sebtype/ja.dict
%{_datadir}/icons/hicolor/*/status/sebtype-*.png
%{_datadir}/icons/hicolor/scalable/status/sebtype-*.svg
%{_bindir}/sebtype-setup
%{_libexecdir}/sebtype
