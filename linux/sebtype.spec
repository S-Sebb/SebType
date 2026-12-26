# SebType's standalone Linux input method (#190, #789, #870): pure-Rust /usr/bin/sebtype-im
# (crates/sebtype-linux-im over sebtype-core, sebtype-pinyin, sebtype-wubi, sebtype-japanese, sebtype-lm),
# hosting SebType's own zero-GPL 中文 Pinyin (#564), optional Wubi 86 (#738), and 日本語 KanaKanjiEngine (#565)
# (data/chinese/zh.dict, data/wubi/wb86.dict, data/japanese/ja.dict), with SebType's Chinese and Japanese
# models (chinese.sblm, japanese.sblm).
# With it, what setup's user part installs into each account (#421), in %%{_libexecdir}/sebtype: setup itself
# (sebtype-setup) and the Configurator (pc/configurator), so a PC with this package needs no checkout or build tools.
# sebtype-im is compiled in pure Rust with zero third-party Rust crates or external ML deps:
# the package needs no soname a Fedora release can drop, only ABI-stable core OS libraries (glibc, GCC,
# systemd, wayland-client, xkbcommon, xcb, cairo, pango, libpng, fontconfig), so Fedora system upgrades go
# through cleanly.
# build.sh sets the version, release, and cache_root (which keeps the crates and cached components).

# Per-component cache hashes passed by build.sh (#727); defaults keep rpmspec queries working standalone.
%{!?configurator_hash:%global configurator_hash dev}
%{!?configurator_license_hash:%global configurator_license_hash dev}
%{!?timings_log:%global timings_log /work/sebtype-timings.log}

Name:           sebtype
Version:        %{sebtype_version}
Release:        %{sebtype_release}
Summary:        SebType: standalone English, 中文 and 日本語 input method
# SebType's code (including sebtype-im, sebtype-rt, tray, Wayland IM, XIM, IBus portal, and candidate renderer)
# Apache-2.0; zh.dict CC-BY-SA-4.0 (data/chinese/LICENSE); wb86.dict LGPL-3.0-or-later (data/wubi/LICENSE);
# ja.dict CC-BY-SA-4.0 with Apache-2.0, BSD-3-Clause, mecab-ipadic, Public Domain, Unicode-3.0 upstream notices
# (data/japanese/LICENSE); the Chinese and Japanese models CC-BY-SA-4.0;
# the Configurator's crates their own. Zero GPL-only or LGPL-2.1 code.
License:        MIT and LGPL-3.0-or-later and BSD-3-Clause and Unicode-3.0 and Public Domain and mecab-ipadic and Apache-2.0 and CC-BY-SA-4.0 and OFL-1.1
URL:            https://github.com/S-Sebb/SebType

# versions.sh's SEBTYPE_SOURCES, packed by build.sh
Source0:        sebtype.tar.gz
# versions.sh's CARGO_ABOUT
Source1:        cargo-about.tar.gz

BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
# Standalone pure-Rust sebtype-im daemon: sd-event/sd-bus, Wayland IM, X11/XIM, Cairo/Pango, and PNG icons (#789)
BuildRequires:  pkgconfig(libpng)
BuildRequires:  systemd-devel
BuildRequires:  wayland-devel
BuildRequires:  libxkbcommon-devel
BuildRequires:  libxcb-devel
BuildRequires:  cairo-devel
BuildRequires:  pango-devel
BuildRequires:  python3
BuildRequires:  git-core
# Pure-Rust sebtype-im and the Configurator
BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  fontconfig-devel

# The tray icons' folders; its file trigger updates hicolor's icon cache.
Requires:       hicolor-icon-theme

ExcludeArch:    ppc ppc64 sparcv9 sparc64 s390x %{ix86}

%description
SebType's standalone Linux input method: English, Chinese (Pinyin and optional Wubi 86) and Japanese
in one native Wayland/XWayland daemon (/usr/bin/sebtype-im) with Picnic and KDE System candidate
windows and a native system tray menu.

%prep
t_prep=$SECONDS
%setup -q -c -n sebtype
cp data/chinese/LICENSE zh-dict-LICENSE
cp data/wubi/LICENSE wb86-dict-LICENSE
cp data/japanese/LICENSE ja-dict-LICENSE
cp data/japanese/SOURCE.txt ja-dict-SOURCE.txt
# Unpack third-party tools only for components whose cache entry in cache_root/components isn't ready.
cfg_lic_cache=%{cache_root}/components/configurator-license/%{configurator_license_hash}
if [[ ! ( -f $cfg_lic_cache/.ready && -s $cfg_lic_cache/configurator-crates-LICENSE ) ]]; then
  mkdir cargo-about && tar -C cargo-about --no-same-owner --strip-components=1 -xf %{SOURCE1}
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

# 1. Pure-Rust standalone sebtype-im daemon (core + Pinyin + Wubi 86 + Japanese + LM; zero third-party
#    crates, built 100% offline with --locked even when configurator's crates.io cache is absent).
t=$SECONDS
mkdir -p build/im-ws
python3 - <<'PY'
import os
import re
import tomllib
from pathlib import Path

root = Path.cwd()
ws_dir = root / "build/im-ws"
# Walk sebtype-linux-im's transitive local path [dependencies] closure so future workspace crates
# outside crates/ or with third-party deps never affect this offline build.
visited_dirs = set()
pkg_names = set()
queue = [root / "crates/sebtype-linux-im"]
while queue:
    crate_dir = queue.pop().resolve()
    if crate_dir in visited_dirs:
        continue
    visited_dirs.add(crate_dir)
    manifest = tomllib.loads((crate_dir / "Cargo.toml").read_text(encoding="utf-8"))
    pkg_names.add(manifest["package"]["name"])
    for dep in manifest.get("dependencies", {}).values():
        if isinstance(dep, dict) and "path" in dep:
            queue.append(crate_dir / dep["path"])

members = sorted(d.relative_to(root).as_posix() for d in visited_dirs)
for top in sorted({m.split("/")[0] for m in members} | {"VERSION", "data", "pc", "windows"}):
    link = ws_dir / top
    if link.is_symlink() or link.exists():
        link.unlink()
    os.symlink(root / top, link)
root_toml = (root / "Cargo.toml").read_text(encoding="utf-8")
profile_idx = root_toml.find("\n[profile.")
profiles = root_toml[profile_idx + 1:] if profile_idx >= 0 else ""
members_block = ",\n".join(f'    "{m}"' for m in members)
ws_toml = f'[workspace]\nresolver = "2"\nmembers = [\n{members_block},\n]\n\n{profiles}'
(ws_dir / "Cargo.toml").write_text(ws_toml, encoding="utf-8")

# Filter root Cargo.lock to only the transitive local closure: any accidental third-party
# dependency in sebtype-linux-im fails --locked --offline immediately.
lock_text = (root / "Cargo.lock").read_text(encoding="utf-8")
parts = lock_text.split("\n[[package]]\n")
kept = []
for blk in parts[1:]:
    m = re.match(r'name = "([^"]+)"', blk)
    if m and m.group(1) in pkg_names:
        kept.append("[[package]]\n" + blk)
(ws_dir / "Cargo.lock").write_text(parts[0] + "\n" + "\n".join(kept), encoding="utf-8")
PY
SEBTYPE_LINUX_IM_REQUIRE_SYSTEM_LIBS=1 \
  RUSTFLAGS="-Cdebuginfo=0 -Cforce-frame-pointers=yes -Clink-arg=-specs=/usr/lib/rpm/redhat/redhat-package-notes" \
  CARGO_HOME="$PWD/build/im-cargo-home" \
  cargo build --release --locked --offline --jobs %{_smp_build_ncpus} \
  --manifest-path build/im-ws/Cargo.toml -p sebtype-linux-im --target-dir build/im-target
record_phase sebtype $((SECONDS - t)) built

# 3. Rust Configurator binary (cached by configurator_sources + BUILD_IMAGE, including VERSION).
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

# 4. The licences of the crates built into the Configurator (#548, pc/configurator/about.toml). cargo-about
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
    --manifest-path pc/configurator/Cargo.toml -c pc/configurator/about.toml -o configurator-crates-LICENSE pc/configurator/about.hbs
  # Every crate the Configurator links has its licence's text there (#548): the proc-macros' crates only run in
  # the build.
  tree=$(CARGO_HOME=%{cache_root}/cargo cargo tree --locked --offline --manifest-path pc/configurator/Cargo.toml \
    -e normal,no-proc-macro --target x86_64-unknown-linux-gnu --prefix none -f '{p}') || exit 1
  crates=$(sed -E 's/^([^ ]+) v([^ ]+).*/  \1 \2/' <<<"$tree" | sort -u | grep -vE '^  sebtype-(configurator|client|ui) ')
  [[ -n $crates ]] || { echo "cargo tree listed none of the Configurator's crates"; exit 1; }
  # grep's status 1: no crate is missing.
  missing=$(grep -vxFf configurator-crates-LICENSE <<<"$crates") || (($? == 1)) || exit 1
  [[ -z $missing ]] || { echo "the Configurator's crates without a licence text:"; echo "$missing"; exit 1; }
  # Append copyright and OFL-1.1 notices for the three fonts embedded in crates/sebtype-ui/src/theme.rs.
  for pair in "Rubik:OFL-Rubik.txt" "Pixelify Sans:OFL-PixelifySans.txt" "Jersey 10:OFL-Jersey10.txt"; do
    font_name=${pair%%:*}
    font_file=${pair#*:}
    {
      printf '\n========================================================================\n'
      printf 'Bundled Font: %s (SIL Open Font License 1.1)\n' "$font_name"
      printf '========================================================================\n\n'
      cat "crates/sebtype-ui/assets/fonts/$font_file"
      printf '\n'
    } >> configurator-crates-LICENSE
  done
  mkdir -p "$(dirname "$cfg_lic_cache")"
  tmp=$(mktemp -d "$(dirname "$cfg_lic_cache")/.tmp.%{configurator_license_hash}.XXXXXX")
  cp configurator-crates-LICENSE "$tmp/configurator-crates-LICENSE"
  publish_component "$tmp" "$cfg_lic_cache"
  record_phase configurator-license $((SECONDS - t)) built
fi
# --- end: configurator-license ---

%check
t=$SECONDS
SEBTYPE_LINUX_IM_REQUIRE_SYSTEM_LIBS=1 \
  RUSTFLAGS="-D warnings" \
  CARGO_HOME="$PWD/build/im-cargo-home" \
  cargo test --profile ci-test --locked --offline --jobs %{_smp_build_ncpus} \
  --manifest-path build/im-ws/Cargo.toml -p sebtype-linux-im --target-dir build/im-test-target
[[ -s configurator-crates-LICENSE ]] || { echo "configurator-crates-LICENSE is missing or empty"; exit 1; }
echo "phase check: $((SECONDS - t)) s" | tee -a "%{timings_log}"

%install
t=$SECONDS
install -Dpm 755 build/im-target/release/sebtype-im %{buildroot}%{_bindir}/sebtype-im
install -Dpm 644 linux/data/dev.sebb.SebType.desktop %{buildroot}%{_datadir}/applications/dev.sebb.SebType.desktop
install -Dpm 644 windows/data/sebtype-logo.png %{buildroot}%{_datadir}/sebtype/picnic-pig.png
install -Dpm 644 engines/sebtype-lm/chinese.sblm %{buildroot}%{_datadir}/sebtype/chinese.sblm
install -Dpm 644 engines/sebtype-lm/japanese.sblm %{buildroot}%{_datadir}/sebtype/japanese.sblm
install -Dpm 644 data/chinese/zh.dict %{buildroot}%{_datadir}/sebtype/zh.dict
install -Dpm 644 data/wubi/wb86.dict %{buildroot}%{_datadir}/sebtype/wb86.dict
install -Dpm 644 data/japanese/ja.dict %{buildroot}%{_datadir}/sebtype/ja.dict

# Tray icons (pc/icons), each size drawn at its own pixels (#275). The tray item sends every size from
# sebtype/tray as its pixmaps (#441). The menu's icons are named sebtype-<state> in hicolor, where every icon
# theme looks last, so they need no icon theme of SebType's (#278).
for d_sz in pc/icons/[0-9]*; do
  sz=$(basename "$d_sz")
  for png in "$d_sz"/*.png; do
    install -Dpm 644 "$png" "%{buildroot}%{_datadir}/sebtype/tray/$sz/$(basename "$png")"
  done
done
for pair in 16:16x16 22:22x22 24:24x24 32:32x32 48:48x48 64:64x64 32:16x16@2 44:22x22@2 48:24x24@2 64:32x32@2; do
  sz=${pair%%:*}
  dir=${pair#*:}
  for svg in pc/icons/scalable/*.svg; do
    base=$(basename "$svg" .svg)
    install -Dpm 644 "pc/icons/$sz/$base.png" "%{buildroot}%{_datadir}/icons/hicolor/$dir/status/sebtype-$base.png"
  done
done
for svg in pc/icons/scalable/*.svg; do
  base=$(basename "$svg")
  install -Dpm 644 "$svg" "%{buildroot}%{_datadir}/icons/hicolor/scalable/status/sebtype-$base"
done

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
%license zh-dict-LICENSE wb86-dict-LICENSE ja-dict-LICENSE ja-dict-SOURCE.txt configurator-crates-LICENSE
%{_bindir}/sebtype-im
%{_bindir}/sebtype-setup
%{_datadir}/applications/dev.sebb.SebType.desktop
%{_datadir}/sebtype/picnic-pig.png
%{_datadir}/sebtype/tray
%{_datadir}/sebtype/chinese.sblm
%{_datadir}/sebtype/japanese.sblm
%{_datadir}/sebtype/zh.dict
%{_datadir}/sebtype/wb86.dict
%{_datadir}/sebtype/ja.dict
%{_datadir}/icons/hicolor/*/status/sebtype-*.png
%{_datadir}/icons/hicolor/scalable/status/sebtype-*.svg
%{_libexecdir}/sebtype
