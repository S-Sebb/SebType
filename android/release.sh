#!/usr/bin/env bash
# Publishes SebType <VERSION> as a GitHub release of this repo, tagged v<VERSION>: one installer per
# platform (Decisions #2, #427): the signed arm64 release APK, where Obtainium picks it up, and what CI built
# from the same commit (docs/install.md): the Windows setup and the Linux installer.
# Run from a clean checkout of origin/main, after the PR that bumps VERSION has merged and its Windows
# setup and Linux RPM runs have passed.
#   android/release.sh --notes-file NOTES            build, check and publish
#   android/release.sh --notes-file NOTES --dry-run  show the key folder and the release body, check the tag and
#                                                    download the PC installers, then stop: no build, no release
# NOTES is the owner-approved patch notes (Decisions #2, 2026-11-21 format); the release body is NOTES up to its
# "<!-- not included -->" line, which starts the internal list of changes left out. Keep NOTES outside the
# checkout (e.g. the release's scratch folder): an untracked file in it stops the release as uncommitted changes.
# The release key is in ~/.config/sebtype-release (SEBTYPE_KEY_DIR overrides it), not ~/.config/sebtype, where
# tools/lib.sh's test_key would sign every test build with it (#603, #692).
set -euo pipefail
source "$(dirname "$0")/../tools/lib.sh"
source "$(dirname "$0")/../linux/versions.sh"
cd "$(dirname "$0")/.."
dry= notes=
while (($#)); do
  case $1 in
    --dry-run) dry=1 ;;
    --notes-file) notes=${2:?--notes-file needs a file}; shift ;;
    *) echo "usage: android/release.sh --notes-file NOTES [--dry-run]" >&2; exit 1 ;;
  esac
  shift
done
[[ -f $notes ]] || { echo "release: --notes-file NOTES (the approved patch notes) is required" >&2; exit 1; }
version=$(cat VERSION)
# Up to the "not included" marker, trailing blank lines dropped.
body=$(sed '/^<!-- not included -->/,$d' "$notes")
[[ $body == *"SebType $version"* ]] ||
  { echo "release: $notes doesn't say \"SebType $version\" before <!-- not included -->: not this release's notes?" >&2; exit 1; }
export SEBTYPE_KEY_DIR=${SEBTYPE_KEY_DIR:-$HOME/.config/sebtype-release}
[[ -f $SEBTYPE_KEY_DIR/sebtype-release.jks && -f $SEBTYPE_KEY_DIR/keystore.password ]] ||
  { echo "release: SebType's release key isn't in $SEBTYPE_KEY_DIR (sebtype-release.jks, keystore.password)" >&2; exit 1; }
if [[ -n $dry ]]; then
  echo "release: key folder $SEBTYPE_KEY_DIR" >&2
  printf 'release: body (%s lines):\n%s\n' "$(wc -l <<<"$body")" "$body" >&2
fi

git fetch -q --tags origin main
[[ -z $(git status --porcelain --ignore-submodules=none) ]] || { echo "release: uncommitted changes" >&2; exit 1; }
[[ $(git rev-parse HEAD) == $(git rev-parse origin/main) ]] ||
  { echo "release: HEAD is not origin/main; the version code counts main's commits" >&2; exit 1; }
gh auth status >/dev/null 2>&1 || { echo "release: gh is not logged in" >&2; exit 1; }

tag="v$version"
head=$(git rev-parse HEAD)
# Each release bumps VERSION in its own PR, so a tag that exists means this version is out already.
if git rev-parse -q --verify "refs/tags/$tag" >/dev/null || gh release view "$tag" >/dev/null 2>&1; then
  echo "release: $tag exists; bump VERSION in a PR first" >&2; exit 1
fi

# What CI built from this commit, before anything is built or published.
mkdir -p "$TASK_OUT"
ci=$(mktemp -d "$TASK_OUT/release-ci.XXXXXX")
trap 'rm -rf "$ci"' EXIT
# ci_artifact <workflow> <what> <artifact>: downloads <artifact> of this commit's successful <workflow> run into
# $ci/<artifact> and prints the run's id. Only main's own runs: a pull_request run reports its head's SHA but
# builds the merge with its base branch.
ci_artifact() {
  local run
  # Picks success in -q, not with --status success: GitHub's status filter can leave out a successful run for hours (#511).
  run=$(gh run list --workflow "$1" --branch main --commit "$head" --json databaseId,event,conclusion \
    -q '[.[] | select(.conclusion == "success" and (.event == "push" or .event == "workflow_dispatch"))][0].databaseId // empty')
  [[ -n $run ]] || { echo "release: no successful $2 run for $head (gh workflow run $1 --ref main)" >&2; return 1; }
  gh run download "$run" -n "$3" -D "$ci/$3" >/dev/null ||
    { echo "release: run $run has no $3 artifact (expired?); run $1 on main again" >&2; return 1; }
  echo "$run"
}
setup_run=$(ci_artifact windows-setup.yml "Windows setup" sebtype-setup)
setup=$TASK_OUT/SebType-setup-$version.exe
[[ -f $ci/sebtype-setup/SebType-setup-$version.exe ]] ||
  { echo "release: run $setup_run built $(ls "$ci/sebtype-setup"), not SebType-setup-$version.exe" >&2; exit 1; }
mv "$ci/sebtype-setup/SebType-setup-$version.exe" "$setup"
# The Linux installer: one self-extracting script packing sebtype and SebType's librime (#427).
linux_run=$(ci_artifact linux-rpm.yml "Linux installer" sebtype-linux-setup)
linux_setup=$TASK_OUT/$SEBTYPE_LINUX_SETUP
[[ -f $ci/sebtype-linux-setup/$SEBTYPE_LINUX_SETUP ]] ||
  { echo "release: run $linux_run built $(ls "$ci/sebtype-linux-setup"), not $SEBTYPE_LINUX_SETUP" >&2; exit 1; }
mv "$ci/sebtype-linux-setup/$SEBTYPE_LINUX_SETUP" "$linux_setup"
echo "release: $tag, version code $(git rev-list --first-parent --count HEAD), Windows setup from run $setup_run, Linux installer from run $linux_run" >&2
[[ -z $dry ]] || { echo "release: dry run, $setup and $linux_setup ready in $TASK_OUT; nothing built or published"; exit; }

apk=$(android/build.sh release)
asset=$TASK_OUT/SebType-$version-arm64-v8a.apk
cp "$apk" "$asset"

# Refuse an APK that isn't signed with SebType's key: Android would refuse it as an update. The key goes by
# its certificate's SHA-256, that of every published release (v0.1.0 and v0.2.0), since a test key
# (tools/lib.sh's test_key) or one made by hand can carry the same name (#603).
release_cert=5fbd64f15b9c3b75bae6f311a0d165d876f805bf62811606bbf0a5b00f769ee9
apksigner=$(ls -d "$ANDROID_HOME"/build-tools/*/apksigner | tail -1)
[[ $("$apksigner" verify --print-certs "$asset" | sed -n 's/^Signer #1 certificate SHA-256 digest: //p') == "$release_cert" ]] ||
  { echo "release: APK not signed with SebType's release key (certificate SHA-256 $release_cert)" >&2; exit 1; }

gh release create "$tag" "$asset" "$setup" "$linux_setup" --target "$head" --title "SebType $version" \
  --notes "$body"
echo "release: published $tag"
