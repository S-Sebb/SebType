# SebType's Linux input method (#190): one Fcitx5 add-on over SebType's core (core/, linux/), which hosts
# librime for 中文 and Mozc for 日本語 (engines/mozc, as libsebtype-mozc.so in the add-on's process, #233), and
# 中文's model around Rime (core/src/chinese.cpp on llama.cpp, engines/sebtype-lm/chinese.gguf, #495).
# With it, what setup's user part installs into each account (#421), in %{_libexecdir}/sebtype: setup itself
# (sebtype-setup), the Configurator (pc/configurator) and SebType's Chinese data (data/rime), so a PC with
# this package needs no checkout or build tools.
# SebType's librime (engines/librime, #101) with librime-lua and librime-octagram is built into the add-on
# (linux/CMakeLists.txt), so Fedora's librime stays installed for other apps and system updates, which sync
# Fedora's packages to the repositories (#527), leave SebType's alone. The libraries librime and core/ link
# (versions.sh's SEBTYPE_DEPS) are built in too (#540): the package then needs no soname a Fedora release
# can drop, only glibc's, GCC's, Fcitx5's, libpng's and fontconfig's, and the system upgrade goes through.
# build.sh sets the version, release, Bazel and its folders (cache_root keeps the crates and data's sources).

# Private libraries: the add-on finds Mozc's by its RUNPATH ($ORIGIN/../sebtype), and nothing else may link it.
%global __provides_exclude_from ^%{_libdir}/(fcitx5|sebtype)/.*\\.so$
%global __requires_exclude ^libsebtype-mozc\\.so

# Per-component cache hashes passed by build.sh (#727); defaults keep rpmspec queries working standalone.
%{!?mozc_hash:%global mozc_hash dev}
%{!?deps_hash:%global deps_hash dev}
%{!?librime_hash:%global librime_hash dev}
%{!?llama_hash:%global llama_hash dev}
%{!?configurator_hash:%global configurator_hash dev}
%{!?configurator_license_hash:%global configurator_license_hash dev}
%{!?rime_data_hash:%global rime_data_hash dev}
%{!?timings_log:%global timings_log /work/sebtype-timings.log}

Name:           sebtype
Version:        %{sebtype_version}
Release:        %{sebtype_release}
Summary:        SebType: English, 中文 and 日本語 in one Fcitx5 input method
# SebType's code Apache-2.0; core/src/rime.cpp and the tray LGPL-2.1-or-later (fcitx5-rime's, Fcitx5's); core/src/mozc.cpp
# and Mozc BSD-3-Clause, with the licences of Mozc's data and third-party code (core/README.md); the Chinese data GPL-3.0-only
# (rime-ice, 白霜) with OpenCC's Apache-2.0 (data/rime/build.sh's SOURCE.txt), the Configurator's crates their own;
# llama.cpp MIT, the Chinese model CC-BY-SA-4.0 (engines/sebtype-lm/README.md); SebType's librime, librime-lua and
# librime-octagram in the add-on BSD-3-Clause, with what they link: glog, LevelDB, Snappy and protobuf BSD-3-Clause,
# yaml-cpp, Lua and RapidJSON (in OpenCC) MIT, marisa-trie BSD-2-Clause or LGPL-2.1-or-later (SebType takes the
# BSD one), OpenCC Apache-2.0; in Mozc's library Abseil Apache-2.0, protobuf BSD-3-Clause and utf8_range MIT.
License:        MIT and GPL-3.0-only and LGPL-2.1-or-later and BSD-3-Clause and (BSD-2-Clause or LGPL-2.1-or-later) and UCD and Public Domain and mecab-ipadic and MS-PL and Apache-2.0 and CC-BY-SA-4.0
URL:            https://github.com/S-Sebb/SebType

# versions.sh's SEBTYPE_SOURCES and engines/mozc, packed by build.sh
Source0:        sebtype.tar.gz
Source1:        mozc.tar.gz
# llama.cpp at engines/sebtype-lm/fetch-llama.sh's pin, packed by build.sh
Source2:        llama.tar.gz
# The Rime plugins SebType's librime builds in: Fedora's librime-lua, octagram at versions.sh's OCTAGRAM_COMMIT
Source3:        librime-lua.tar.gz
Source4:        librime-octagram.tar.gz
# versions.sh's SEBTYPE_DEPS
Source5:        glog.tar.gz
Source6:        yaml-cpp.tar.gz
Source7:        leveldb.tar.gz
Source8:        marisa.tar.gz
Source9:        opencc.tar.gz
Source10:       lua.tar.gz
Source11:       protobuf.tar.gz
Source12:       snappy.tar.gz
# versions.sh's CARGO_ABOUT
Source13:       cargo-about.tar.gz

BuildRequires:  gcc-c++
BuildRequires:  cmake
BuildRequires:  ninja-build
BuildRequires:  pkgconf-pkg-config
BuildRequires:  fcitx5-devel
# The tray's pixmaps (PNG)
BuildRequires:  pkgconfig(libpng)
BuildRequires:  librime-devel
# SebType's librime; its other libraries are SEBTYPE_DEPS.
BuildRequires:  boost-devel >= 1.46
BuildRequires:  gtest-devel
BuildRequires:  python3
BuildRequires:  git-core
BuildRequires:  unzip
# The Configurator
BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  fontconfig-devel
# The Chinese data, compiled with Fedora's librime and the add-on's OpenCC
BuildRequires:  gcc
BuildRequires:  zip
BuildRequires:  curl

Requires:       fcitx5
Requires:       fcitx5-data
# What setup's first step installs, so an update installs a new one with this package: Fcitx5's modules for
# XWayland and older apps.
Requires:       fcitx5-autostart fcitx5-qt fcitx5-qt5 fcitx5-qt6 fcitx5-gtk fcitx5-gtk2 fcitx5-gtk3 fcitx5-gtk4
# setup's user part
Requires:       python3 unzip
# The tray icons' folders; its file trigger updates hicolor's icon cache.
Requires:       hicolor-icon-theme

ExcludeArch:    ppc ppc64 sparcv9 sparc64 s390x %{ix86}

%description
SebType's input method: English, Chinese (Rime) and Japanese (Mozc) in one Fcitx5 add-on, with
SebType's tray menu.

%prep
t_prep=$SECONDS
%setup -q -c -n sebtype
mkdir -p engines
tar -xf %{SOURCE1} && mv mozc engines/
for f in LevelDB Yaml-cpp Marisa-trie OpenCC Protobuf Lua RapidJSON Utf8-range; do
  cp android/native/src/main/assets/licenses/$f-LICENSE.txt "$(tr A-Z a-z <<<"$f")-LICENSE"
done
# Unpack third-party sources only for components whose cache entry in cache_root/components isn't ready.
llama_cache=%{cache_root}/components/llama/%{llama_hash}
if [[ ! ( -f $llama_cache/.ready && -s $llama_cache/lib/libllama.a && -s $llama_cache/lib/libggml.a \
      && -s $llama_cache/lib/libggml-cpu.a && -s $llama_cache/lib/libggml-base.a && -s $llama_cache/LICENSE ) ]]; then
  tar -xf %{SOURCE2}
fi
librime_cache=%{cache_root}/components/librime/%{librime_hash}
if [[ ! ( -f $librime_cache/.ready && -s $librime_cache/librime.a \
      && -s $librime_cache/licenses/librime-LICENSE && -s $librime_cache/licenses/librime-lua-LICENSE \
      && -s $librime_cache/licenses/librime-octagram-LICENSE ) ]]; then
  tar -C engines/librime/plugins -xf %{SOURCE3} && mv engines/librime/plugins/{librime-lua-master,lua}
  tar -C engines/librime/plugins -xf %{SOURCE4} && mv engines/librime/plugins/librime-octagram-* engines/librime/plugins/octagram
  # Lua in librime-lua's place for it (thirdparty/lua5.4), its library alone.
  lua=engines/librime/plugins/lua/thirdparty/lua5.4
  mkdir -p "$lua" && tar -C "$lua" --no-same-owner --strip-components=1 -xf %{SOURCE10} && rm "$lua"/{lua,onelua,ltests}.c
fi
deps_cache=%{cache_root}/components/deps/%{deps_hash}
if [[ ! ( -f $deps_cache/.ready && -s $deps_cache/root/lib/libprotobuf.a && -x $deps_cache/root/bin/protoc \
      && -s $deps_cache/licenses/glog-LICENSE && -s $deps_cache/licenses/snappy-LICENSE ) ]]; then
  for d in glog yaml-cpp snappy leveldb marisa opencc protobuf; do
    mkdir -p "deps/$d" && tar -C "deps/$d" --no-same-owner --strip-components=1 -xf "%{_sourcedir}/$d.tar.gz"
  done
fi
cfg_lic_cache=%{cache_root}/components/configurator-license/%{configurator_license_hash}
if [[ ! ( -f $cfg_lic_cache/.ready && -s $cfg_lic_cache/configurator-crates-LICENSE ) ]]; then
  mkdir cargo-about && tar -C cargo-about --no-same-owner --strip-components=1 -xf %{SOURCE13}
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

# 1. Mozc as a library, with Bazel (its caches are kept between builds), before the add-on that links it.
# Bazel downloads nothing: build.sh fetched it and all it needs, capped, into mozc_downloads (#361).
# --- recipe: mozc ---
t=$SECONDS
mozc_cache=%{cache_root}/components/mozc/%{mozc_hash}
if [[ -f $mozc_cache/.ready && -s $mozc_cache/libsebtype-mozc.so && -s $mozc_cache/abseil-LICENSE ]]; then
  touch -c "$mozc_cache/.ready"
  install -pm 755 "$mozc_cache/libsebtype-mozc.so" libsebtype-mozc.so
  cp "$mozc_cache/abseil-LICENSE" abseil-LICENSE
  record_phase mozc $((SECONDS - t)) cached
else
  pushd engines/mozc/src
  %{bazel} --output_user_root=%{bazel_root} build --disk_cache=%{bazel_root}/disk-cache \
    --registry=file://%{mozc_downloads}/registry --repository_cache=%{mozc_downloads}/repos \
    --repository_disable_download --jobs=%{_smp_build_ncpus} --show_progress_rate_limit=60 \
    -c opt --config oss_linux --config release_build //sebtype:libsebtype-mozc.so
  install -pm 755 bazel-bin/sebtype/libsebtype-mozc.so ../../../libsebtype-mozc.so
  # Abseil is in it too (its protobuf and utf8_range have the licences above).
  cp "$(%{bazel} --output_user_root=%{bazel_root} info output_base)/external/abseil-cpp+/LICENSE" ../../../abseil-LICENSE
  popd
  mkdir -p "$(dirname "$mozc_cache")"
  tmp=$(mktemp -d "$(dirname "$mozc_cache")/.tmp.%{mozc_hash}.XXXXXX")
  install -pm 755 libsebtype-mozc.so "$tmp/libsebtype-mozc.so"
  cp abseil-LICENSE "$tmp/abseil-LICENSE"
  publish_component "$tmp" "$mozc_cache"
  record_phase mozc $((SECONDS - t)) built
fi
# --- end: mozc ---

# 2. SEBTYPE_DEPS, static and position-independent, into a cached prefix for librime and the add-on
# (linux/CMakeLists.txt). Their own policies predate CMake 4, and LevelDB and OpenCC take Snappy's and
# marisa's headers and libraries from there. LevelDB with Snappy, as Fedora's: Rime's user dictionaries are
# compressed with it. No crc32c or tcmalloc for LevelDB, no gflags or libunwind for glog, no DartsDict for
# OpenCC (the data's dictionaries are ocd2): each would be another shared library.
# --- recipe: deps ---
t=$SECONDS
deps_cache=%{cache_root}/components/deps/%{deps_hash}
if [[ -f $deps_cache/.ready && -s $deps_cache/root/lib/libprotobuf.a && -x $deps_cache/root/bin/protoc \
      && -s $deps_cache/licenses/glog-LICENSE && -s $deps_cache/licenses/snappy-LICENSE ]]; then
  touch -c "$deps_cache/.ready"
  root=$deps_cache/root
  cp "$deps_cache/licenses/glog-LICENSE" glog-LICENSE
  cp "$deps_cache/licenses/snappy-LICENSE" snappy-LICENSE
  record_phase SEBTYPE_DEPS $((SECONDS - t)) cached
else
  mkdir -p "$(dirname "$deps_cache")"
  tmp=$(mktemp -d "$(dirname "$deps_cache")/.tmp.%{deps_hash}.XXXXXX")
  root=$tmp/root
  mkdir -p "$root"/{bin,include,lib,share} "$tmp/licenses"
  ncpus=%{_smp_build_ncpus}
  half_jobs=$(( (ncpus + 1) / 2 ))
  quad_jobs=$(( ncpus >= 4 ? ncpus / 4 : 1 ))
  build_dep() {
    local jobs=$1 d=$2; shift 2
    cmake -S "deps/$d" -B "deps/build/$d" -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$root" \
      -DCMAKE_INSTALL_LIBDIR=lib -DBUILD_SHARED_LIBS=OFF -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
      -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DBUILD_TESTING=OFF -DCMAKE_CXX_FLAGS="${CXXFLAGS-} -I$root/include ${cxxflags-}" \
      -DCMAKE_EXE_LINKER_FLAGS="-L$root/lib" "$@" >/dev/null &&
      ninja -C "deps/build/$d" -j "$jobs" install || { echo "build_dep $d failed" >&2; return 1; }
  }
  # Wave 1: snappy and marisa in parallel (required by leveldb and opencc).
  pids=()
  build_dep "$half_jobs" snappy -DSNAPPY_BUILD_TESTS=OFF -DSNAPPY_BUILD_BENCHMARKS=OFF & pids+=($!)
  build_dep "$half_jobs" marisa -DENABLE_TOOLS=OFF & pids+=($!)
  rc=0; for p in "${pids[@]}"; do wait "$p" || rc=1; done; ((rc == 0)) || exit 1
  # Wave 2: glog, yaml-cpp, leveldb and opencc in parallel.
  # yaml-cpp 0.8.0 uses uint16_t without <cstdint>, which GCC 16's headers no longer bring in (fixed after 0.8.0).
  pids=()
  build_dep "$quad_jobs" glog -DWITH_GFLAGS=OFF -DWITH_GTEST=OFF -DWITH_UNWIND=none & pids+=($!)
  cxxflags="-include cstdint" build_dep "$quad_jobs" yaml-cpp -DYAML_CPP_BUILD_TESTS=OFF -DYAML_CPP_BUILD_TOOLS=OFF & pids+=($!)
  build_dep "$quad_jobs" leveldb -DLEVELDB_BUILD_TESTS=OFF -DLEVELDB_BUILD_BENCHMARKS=OFF -DHAVE_SNAPPY=ON -DHAVE_CRC32C=OFF -DHAVE_TCMALLOC=OFF & pids+=($!)
  build_dep "$quad_jobs" opencc -DENABLE_DARTS=OFF -DUSE_SYSTEM_MARISA=ON -DLIBMARISA="$root/lib/libmarisa.a" & pids+=($!)
  rc=0; for p in "${pids[@]}"; do wait "$p" || rc=1; done; ((rc == 0)) || exit 1
  # Wave 3: protobuf with all cores.
  build_dep "$ncpus" protobuf -Dprotobuf_BUILD_TESTS=OFF -Dprotobuf_WITH_ZLIB=OFF -Dprotobuf_BUILD_SHARED_LIBS=OFF
  cp deps/glog/COPYING "$tmp/licenses/glog-LICENSE"
  cp deps/snappy/COPYING "$tmp/licenses/snappy-LICENSE"
  publish_component "$tmp" "$deps_cache"
  root=$deps_cache/root
  cp "$deps_cache/licenses/glog-LICENSE" glog-LICENSE
  cp "$deps_cache/licenses/snappy-LICENSE" snappy-LICENSE
  record_phase SEBTYPE_DEPS $((SECONDS - t)) built
fi
# --- end: deps ---

# 3. SebType's static librime (with merged librime-lua + librime-octagram + in-tree Lua 5.4).
# --- recipe: librime ---
t=$SECONDS
librime_cache=%{cache_root}/components/librime/%{librime_hash}
if [[ -f $librime_cache/.ready && -s $librime_cache/librime.a \
      && -s $librime_cache/licenses/librime-LICENSE && -s $librime_cache/licenses/librime-lua-LICENSE \
      && -s $librime_cache/licenses/librime-octagram-LICENSE ]]; then
  touch -c "$librime_cache/.ready"
  cp "$librime_cache/licenses/librime-LICENSE" librime-LICENSE
  cp "$librime_cache/licenses/librime-lua-LICENSE" librime-lua-LICENSE
  cp "$librime_cache/licenses/librime-octagram-LICENSE" librime-octagram-LICENSE
  record_phase librime $((SECONDS - t)) cached
else
  cmake -S engines/librime -B librime-build -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DBUILD_SHARED_LIBS=OFF -DBUILD_MERGED_PLUGINS=ON -DENABLE_EXTERNAL_PLUGINS=OFF \
    -DBUILD_TOOLS=OFF -DCMAKE_DISABLE_FIND_PACKAGE_Gflags=ON \
    -DGlog_INCLUDE_PATH="$root/include" -DYamlCpp_INCLUDE_PATH="$root/include" \
    -DYamlCpp_NEW_API="$root/include" -DLevelDb_INCLUDE_PATH="$root/include" \
    -DMarisa_INCLUDE_PATH="$root/include" -DOpencc_INCLUDE_PATH="$root/include" \
    -DGlog_LIBRARY="$root/lib/libglog.a" -DYamlCpp_LIBRARY="$root/lib/libyaml-cpp.a" \
    -DLevelDb_LIBRARY="$root/lib/libleveldb.a;$root/lib/libsnappy.a" \
    -DMarisa_LIBRARY="$root/lib/libmarisa.a" \
    -DOpencc_LIBRARY="$root/lib/libopencc.a;$root/lib/libmarisa.a" >/dev/null
  ninja -C librime-build -j %{_smp_build_ncpus} rime-static
  mkdir -p "$(dirname "$librime_cache")"
  tmp=$(mktemp -d "$(dirname "$librime_cache")/.tmp.%{librime_hash}.XXXXXX")
  mkdir -p "$tmp/licenses"
  cp librime-build/lib/librime.a "$tmp/librime.a"
  cp engines/librime/LICENSE "$tmp/licenses/librime-LICENSE"
  cp engines/librime/plugins/lua/LICENSE "$tmp/licenses/librime-lua-LICENSE"
  cp engines/librime/plugins/octagram/LICENSE "$tmp/licenses/librime-octagram-LICENSE"
  publish_component "$tmp" "$librime_cache"
  cp "$librime_cache/licenses/librime-LICENSE" librime-LICENSE
  cp "$librime_cache/licenses/librime-lua-LICENSE" librime-lua-LICENSE
  cp "$librime_cache/licenses/librime-octagram-LICENSE" librime-octagram-LICENSE
  record_phase librime $((SECONDS - t)) built
fi
# --- end: librime ---

# 4. llama.cpp static libs (AVX2/FMA/F16C, GGML_NATIVE=OFF) for SebType's Chinese model (#495).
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

# 5. SebType core + Fcitx5 add-on + unit tests.
t=$SECONDS
cmake -S linux -B build -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=%{_prefix} \
  -DCMAKE_INSTALL_LIBDIR=%{_lib} -DSEBTYPE_MOZC_LIB="$PWD/libsebtype-mozc.so" \
  -DSEBTYPE_RIME_LIB="$librime_cache/librime.a" -DSEBTYPE_LLAMA_DIR="$llama_cache" -DSEBTYPE_DEPS="$root"
ninja -C build -j %{_smp_build_ncpus}
record_phase sebtype $((SECONDS - t)) built

# 6. Rust Configurator binary (cached by configurator_sources + BUILD_IMAGE, including VERSION).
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

# 7. The licences of the crates built into the Configurator (#548, pc/configurator/about.toml). cargo-about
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

# 8. Chinese Rime data (data/rime/build.sh), cached by data/rime + OpenCC + BUILD_IMAGE.
# --- recipe: rime-data ---
t=$SECONDS
rime_data_cache=%{cache_root}/components/rime-data/%{rime_data_hash}
if [[ -f $rime_data_cache/.ready && -s $rime_data_cache/rime-data.zip ]]; then
  touch -c "$rime_data_cache/.ready"
  mkdir -p chinese-data/rime
  cp "$rime_data_cache/rime-data.zip" chinese-data/rime/rime-data.zip
  record_phase rime-data $((SECONDS - t)) cached
else
  HOME=%{cache_root}/home OPENCC_LIBS="$root/lib/libopencc.a $root/lib/libmarisa.a" data/rime/build.sh chinese-data >/dev/null
  mkdir -p "$(dirname "$rime_data_cache")"
  tmp=$(mktemp -d "$(dirname "$rime_data_cache")/.tmp.%{rime_data_hash}.XXXXXX")
  cp chinese-data/rime/rime-data.zip "$tmp/rime-data.zip"
  publish_component "$tmp" "$rime_data_cache"
  record_phase rime-data $((SECONDS - t)) built
fi
# --- end: rime-data ---

%check
t=$SECONDS
ctest --test-dir build/core --output-on-failure
[[ -s configurator-crates-LICENSE ]] || { echo "configurator-crates-LICENSE is missing or empty"; exit 1; }
echo "phase check: $((SECONDS - t)) s" | tee -a "%{timings_log}"

%install
t=$SECONDS
# Not librime's component (linux/CMakeLists.txt)
DESTDIR=%{buildroot} cmake --install build --component Unspecified
# setup's user part, run from here: it finds these beside it (pc/linux/setup-ime.sh), and SebType's version in
# versions.sh, which in the checkout reads it from VERSION.
d=%{buildroot}%{_libexecdir}/sebtype
install -Dpm 755 pc/linux/setup-ime.sh $d/setup-ime.sh
install -pm 644 pc/linux/mozc-keymap.tsv $d/
sed 's|^SEBTYPE_VERSION=.*|SEBTYPE_VERSION=%{version}|' linux/versions.sh > $d/versions.sh
install -pm 755 sebtype-configurator $d/
install -pm 644 android/app/src/main/res/mipmap-xxxhdpi/ic_launcher_round.png $d/sebtype-configurator.png
install -pm 644 chinese-data/rime/rime-data.zip $d/
mkdir -p %{buildroot}%{_bindir}
ln -s ../libexec/sebtype/setup-ime.sh %{buildroot}%{_bindir}/sebtype-setup
echo "phase install: $((SECONDS - t)) s" | tee -a "%{timings_log}"

%files
%license engines/mozc/LICENSE librime-LICENSE librime-lua-LICENSE librime-octagram-LICENSE llama.cpp-LICENSE
%license glog-LICENSE yaml-cpp-LICENSE snappy-LICENSE leveldb-LICENSE marisa-trie-LICENSE opencc-LICENSE protobuf-LICENSE lua-LICENSE
%license rapidjson-LICENSE abseil-LICENSE utf8-range-LICENSE configurator-crates-LICENSE
%{_libdir}/fcitx5/sebtype.so
%{_datadir}/fcitx5/addon/sebtype.conf
%{_datadir}/sebtype/fcitx5/addon/notificationitem.conf
%{_datadir}/sebtype/tray
%{_datadir}/sebtype/chinese.gguf
%{_libdir}/sebtype
%{_datadir}/icons/hicolor/*/status/sebtype-*.png
%{_datadir}/icons/hicolor/scalable/status/sebtype-*.svg
%{_bindir}/sebtype-setup
%{_libexecdir}/sebtype
