#!/bin/sh
# Builds and signs a release. Usage: ./release.sh <secret key file> <GnuPG folder with the Flatpak key>
#   target/dist   the files for the GitHub release
#   target/pages  the Flatpak repository, for the gh-pages branch
# Raise the version in Cargo.toml and add it to the metainfo file first: installed copies only accept a higher one.
set -eu
cd "$(dirname "$0")"
secret=$(realpath "$1")
flatpak_keys=$(realpath "$2")
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
grep -q "<release version=\"$version\"" packaging/io.github.daelso.machinecove.metainfo.xml ||
    { echo "version $version is missing in the metainfo file" >&2; exit 1; }
cargo test --workspace --quiet
rm -rf target/dist target/pages
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build"
export CFLAGS="${CFLAGS:-} -ffile-prefix-map=$HOME=/build"
cargo build --quiet --release --locked --target-dir target/publish -p machinecove-cli -p machinecove-release
program=target/publish/release/machinecove
packaging/appimage.sh "$program" target/publish/MachineCove.AppImage
target/publish/release/machinecove-release pack --secret "$secret" "$program" target/publish/MachineCove.AppImage target/dist
cp packaging/install.sh packaging/Install-MachineCove.desktop target/dist/

mkdir -p target/pages
docker build -q -t machinecove-flatpak packaging/flatpak >/dev/null
docker run --rm --network none -v "$PWD:/src:ro" -v "$PWD/target/pages:/out" -v "$flatpak_keys:/keys:ro" \
    machinecove-flatpak sh -c "/src/packaging/flatpak/build.sh /src/$program /keys /out && chown -R $(id -u):$(id -g) /out"
echo "Ready: target/dist and target/pages"
