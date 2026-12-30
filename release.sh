#!/bin/sh
# Builds and signs a release in target/dist. Usage: ./release.sh <secret key file>
# Raise the version in Cargo.toml first: installed copies only accept a higher one.
set -eu
cd "$(dirname "$0")"
cargo test --workspace --quiet
rm -rf target/dist
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build"
export CFLAGS="${CFLAGS:-} -ffile-prefix-map=$HOME=/build"
cargo build --quiet --release --locked --target-dir target/publish -p machinecove-cli -p machinecove-release
target/publish/release/machinecove-release pack --secret "$1" target/publish/release/machinecove target/dist
