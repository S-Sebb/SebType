#!/usr/bin/env bash
# Builds the Configurator, its unit tests (release), its test build (sebtype-configurator-update-test,
# next to it), and the sync server (sebtype-sync) and prints their paths. The tests run those executables,
# built in the build lock (#248):
#
#   tools/build.sh 30 NAME pc/configurator/build.sh
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
# The tests' build first (#422: it takes a release served on 127.0.0.1), then the shipping binaries.
cargo build --release -p sebtype-configurator --features update-test >&2
cp -f target/release/sebtype-configurator target/release/sebtype-configurator-update-test
cargo build --release -p sebtype-configurator -p sebtype-sync -p sebtype-tools >&2
tests=$(cargo test --release -p sebtype-configurator --features ui-test --no-run --message-format=json | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p')
cp -f "$tests" target/release/sebtype-configurator-test
# setup-ime.sh rebuilds a Configurator older than its sources, and a fake account (test-setup-ime.sh) has
# nothing to rebuild with: this one is current.
touch target/release/sebtype-configurator
echo "$root/target/release/sebtype-configurator"
echo "$root/target/release/sebtype-configurator-test"
echo "$root/target/release/sebtype-configurator-update-test"
echo "$root/target/release/sebtype-sync"
echo "$root/target/release/sebtype-tools"
