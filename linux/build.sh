#!/usr/bin/env bash
# Builds SebType's Linux input method RPM (#190): the Fcitx5 add-on over core/ and Mozc's library, with
# sebtype.spec in the pinned Fedora container (versions.sh). Prints the RPM's path, named by a hash of the
# sources it packs (versions.sh's sebtype_key, #326), so each tree's tests find their own code's RPM.
#
#   linux/build.sh    # -> $CACHE/sebtype/sebtype-<version>-<release>.<key>.x86_64.rpm
#
# Mozc's Bazel caches stay in $BAZEL_CACHE/mozc/work (tools/lib.sh), so a rebuild compiles only what changed. Runs in the shared build lock (tools/lib.sh), the container on the lock's cores and memory.
# The Configurator's crates and the Chinese data's sources (data/rime/build.sh) are cached there too.
# Bazel downloads nothing (#361), as in the phone's Mozc builds (tools/mozc-bazel.sh): mozc_fetch fetches Bazel,
# the registry's files and the archives tools/mozc-downloads.tsv lists, capped, into the phone's builds' cache,
# and the spec runs that Bazel from there with downloads disabled.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$here/..
# shellcheck source-path=SCRIPTDIR source=versions.sh
source "$here/versions.sh"
# shellcheck source-path=SCRIPTDIR source=rpm-sources.sh
source "$here/rpm-sources.sh"
# shellcheck source-path=SCRIPTDIR source=../tools/lib.sh
source "$root/tools/lib.sh"
# shellcheck source-path=SCRIPTDIR source=../tools/mozc-bazel.sh
source "$root/tools/mozc-bazel.sh"
# A caller that has the key already passes it.
key=${SEBTYPE_SOURCES_KEY:-$(sebtype_key)}
# The keyed RPMs no tree used for two weeks (sebtype_unpack touches them); those named by version alone stay.
mkdir -p "$SEBTYPE_CACHE"
find "$SEBTYPE_CACHE" -maxdepth 1 -regextype posix-extended -regex '.*\.[0-9a-f]{12}\.x86_64\.rpm' -mtime +14 -delete
# Bazel's caches and component caches for incremental builds, so a rebuild compiles only what changed.
MOZC_CACHE=$BAZEL_CACHE/mozc
mkdir -p "$MOZC_CACHE/work"
downloads=$BAZEL_CACHE/mozc-android
mkdir -p "$downloads"

t_prep=$SECONDS
mozc_hash=$(sebtype_mozc_hash)
deps_hash=$(sebtype_deps_hash)
llama_hash=$(sebtype_llama_hash)
configurator_hash=$(sebtype_configurator_hash)
configurator_license_hash=$(sebtype_configurator_license_hash)

comp=$MOZC_CACHE/work/components
# Mark each ready component in use before checking so another build's 14-day cleanup cannot remove it.
comp_ready() {
  local dir=$comp/$1/$2 f
  shift 2
  touch -c "$dir/.ready" 2>/dev/null || true
  [[ -f $dir/.ready ]] || return 1
  for f in "$@"; do [[ -s $dir/$f ]] || return 1; done
}
cached_list=() built_list=()
mozc_cached=0
if comp_ready mozc "$mozc_hash" libsebtype-mozc.so abseil-LICENSE; then mozc_cached=1; cached_list+=(mozc); else built_list+=(mozc); fi
deps_cached=0
if comp_ready deps "$deps_hash" root/lib/libprotobuf.a root/bin/protoc root/lib/libopencc.a root/lib/libmarisa.a &&
   [[ -x $comp/deps/$deps_hash/root/bin/protoc ]]; then deps_cached=1; cached_list+=(SEBTYPE_DEPS); else built_list+=(SEBTYPE_DEPS); fi
llama_cached=0
if comp_ready llama "$llama_hash" lib/libllama.a lib/libggml.a lib/libggml-cpu.a lib/libggml-base.a LICENSE; then
  llama_cached=1; cached_list+=(llama)
else built_list+=(llama); fi
if comp_ready configurator "$configurator_hash" sebtype-configurator &&
   [[ -x $comp/configurator/$configurator_hash/sebtype-configurator ]]; then cached_list+=(configurator); else built_list+=(configurator); fi
cfg_lic_cached=0
if comp_ready configurator-license "$configurator_license_hash" configurator-crates-LICENSE; then
  cfg_lic_cached=1; cached_list+=(configurator-license)
else built_list+=(configurator-license); fi

stage=$(rpm_stage)
trap 'rm -rf "$stage"' EXIT
if ((mozc_cached)); then
  bazel=/bin/false
  # Only LICENSE and the .proto files core/ compiles with protoc are needed when libsebtype-mozc.so is cached.
  (cd "$(dirname "$root/$SEBTYPE_MOZC")" &&
    tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -c mozc/LICENSE mozc/src/protocol/*.proto) |
    gzip -n > "$stage/sources/mozc.tar.gz"
else
  bazel=$(mozc_fetch "$downloads")
  pack_source "$root/$SEBTYPE_MOZC" "$stage/sources/mozc.tar.gz"
fi
if ((!deps_cached)); then
  for ((i = 0; i < ${#SEBTYPE_DEPS[@]}; i += 3)); do
    fetch_pinned "${SEBTYPE_DEPS[@]:i:3}" "$stage/sources"
  done
fi
if ((!cfg_lic_cached)); then
  fetch_pinned "${CARGO_ABOUT[@]}" "$stage/sources"
fi
if ((!llama_cached)); then
  llama=$("$root/engines/sebtype-lm/fetch-llama.sh")
  tar -C "$llama" --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --exclude=.git --transform 's,^\.,llama,' -c . |
    gzip -n > "$stage/sources/llama.tar.gz"
fi
tar -C "$root" --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --exclude=pc/configurator/target \
  "${SEBTYPE_NOT_BUILT[@]/#/--exclude=}" -c "${SEBTYPE_SOURCES[@]}" |
  gzip -n > "$stage/sources/sebtype.tar.gz"
echo "phase sources-prep: $((SECONDS - t_prep)) s (cached: ${cached_list[*]:-none}; build: ${built_list[*]:-none})" >&2

# Builder image: the pinned Fedora with the spec's build dependencies. Keyed on BUILD_IMAGE + BuildRequires
# lines only so spec script edits don't invalidate the image (#727); dnf's downloads capped at 35 MB/s.
t_img=$SECONDS
image=localhost/sebtype-builder:$(sebtype_builder_hash)
if ! podman image exists "$image"; then
  img_status=built
  # --no-cache: the spec is mounted, not copied, so a cached layer of another spec would match.
  podman build -q --no-cache -t "$image" -v "$here/sebtype.spec:/pkg.spec:ro,Z" -f - "$SEBTYPE_CACHE" <<EOF2 >/dev/null
FROM $BUILD_IMAGE
RUN dnf -y --setopt=throttle=35M install rpm-build 'dnf5-command(builddep)' && \
  dnf -y --setopt=throttle=35M builddep -D 'sebtype_version 0' -D 'sebtype_release 0' /pkg.spec && dnf clean all && \
  rpmspec -q --buildrequires -D 'sebtype_version 0' -D 'sebtype_release 0' /pkg.spec | \
  sed 's/ .*//' | xargs -d '\n' rpm -q --whatprovides | { ! grep '^no package provides'; } >&2
EOF2
else
  img_status=cached
fi
echo "phase builder-image: $((SECONDS - t_img)) s ($img_status)" >&2

inner=$(cat <<'EOF2'
set -euo pipefail
ver=$1 rel=$2 ncpus=$3 bazel=$4 dl=$5
shift 5
mozc_h=$1 deps_h=$2 llama_h=$3 cfg_h=$4 cfg_lic_h=$5
rm -rf /work/sebtype-top
: > /out/sebtype-timings.log
t_rpm=$SECONDS
rpmbuild -bb --define '_topdir /work/sebtype-top' --define '_sourcedir /sources' --define "sebtype_version $ver" \
  --define "sebtype_release $rel" --define 'debug_package %{nil}' --define "_smp_build_ncpus $ncpus" \
  --define 'bazel_root /work/bazel' --define "bazel $bazel" --define "mozc_downloads $dl" --define 'cache_root /work' \
  --define "mozc_hash $mozc_h" --define "deps_hash $deps_h" --define "llama_hash $llama_h" \
  --define "configurator_hash $cfg_h" --define "configurator_license_hash $cfg_lic_h" \
  --define 'timings_log /out/sebtype-timings.log' \
  /pkg.spec > /work/sebtype-build.log 2>&1 || { tail -30 /work/sebtype-build.log; exit 1; }
rpm_total=$((SECONDS - t_rpm))
recorded=$(awk '{sum += $3} END {print sum + 0}' /out/sebtype-timings.log)
pkg=$((rpm_total - recorded))
((pkg < 0)) && pkg=0
echo "phase packaging: $pkg s" >> /out/sebtype-timings.log
# Prune local component cache entries unused for two weeks and stray temp dirs (safe inside build_lock).
if [[ -d /work/components ]]; then
  find /work/components -mindepth 2 -maxdepth 2 -type d -name '.tmp.*' -exec rm -rf {} +
  while IFS= read -r ready; do
    rm -rf "$(dirname "$ready")"
  done < <(find /work/components -mindepth 3 -maxdepth 3 -name .ready -mtime +14)
fi
cp /work/sebtype-top/RPMS/x86_64/*.rpm /out/
EOF2
)
start=$SECONDS
rc=0
build_lock 120 "sebtype build" \
  podman run --rm --cpus "$BUILD_JOBS" --memory "${BUILD_MEMORY_GB}g" --memory-swap "${BUILD_MEMORY_GB}g" -v "$MOZC_CACHE/work:/work:Z" \
  -v "$downloads:$downloads:z" \
  -v "$stage/sources:/sources:ro,Z" -v "$stage/rpms:/out:Z" -v "$here/sebtype.spec:/pkg.spec:ro,Z" "$image" \
  bash -c "$inner" inner "$SEBTYPE_VERSION" "$SEBTYPE_RPM_RELEASE" "$BUILD_JOBS" "$bazel" "$downloads" \
  "$mozc_hash" "$deps_hash" "$llama_hash" "$configurator_hash" "$configurator_license_hash" || rc=$?
[[ -s $stage/rpms/sebtype-timings.log ]] && cat "$stage/rpms/sebtype-timings.log" >&2
((rc == 0)) || exit "$rc"
rpm=$(sebtype_rpm "$key")
cp "$stage/rpms/$SEBTYPE_RPM" "$rpm.$$.part" && mv -f "$rpm.$$.part" "$rpm"  # per build: two trees with the same sources may publish at once
echo "built in $((SECONDS - start)) s (logs: $MOZC_CACHE/work/sebtype-build.log)" >&2
echo "$rpm"
