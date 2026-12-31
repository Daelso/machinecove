#!/bin/sh
# Packs a built program as an AppImage. Usage: packaging/appimage.sh <program> <AppImage to write>
set -eu
program=$(realpath "$1")
out=$(realpath -m "$2")
cd "$(dirname "$0")/.."

# An AppImage is this small starter, which needs no FUSE library on the system, followed by the packed files.
runtime=target/tools/appimage-runtime
url=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
sum=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
mkdir -p target/tools
echo "$sum  $runtime" | sha256sum -c --status 2>/dev/null || curl -fsSL -o "$runtime" "$url"
echo "$sum  $runtime" | sha256sum -c --quiet

id=io.github.daelso.machinecove
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
install -Dm755 "$program" "$dir/files/usr/bin/machinecove"
install -Dm644 crates/engine/art/icon.png "$dir/files/$id.png"
install -Dm644 "packaging/$id.desktop" "$dir/files/$id.desktop"
install -Dm644 "packaging/$id.metainfo.xml" "$dir/files/usr/share/metainfo/$id.appdata.xml"
install -Dm644 LICENSE "$dir/files/usr/share/licenses/$id/LICENSE"
install -Dm644 -t "$dir/files/usr/share/licenses/$id/inno" vendor/inno/LICENSE-*.md
ln -s usr/bin/machinecove "$dir/files/AppRun"
ln -s "$id.png" "$dir/files/.DirIcon"
mksquashfs "$dir/files" "$dir/packed" -root-owned -noappend -quiet -no-progress -comp zstd -b 128K
mkdir -p "$(dirname "$out")"
cat "$runtime" "$dir/packed" > "$out"
chmod 755 "$out"
