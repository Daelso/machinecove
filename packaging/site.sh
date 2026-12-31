#!/bin/sh
# Puts the website together, from packaging/site and the pictures, art and fonts the program uses.
# Usage: site.sh <folder to write>
set -eu
root=$(dirname "$0")/..
out=$1
mkdir -p "$out/pictures" "$out/fonts"
cp "$root"/packaging/site/* "$out/"
cp "$root"/docs/pictures/*.png "$root/crates/engine/art/icon.png" "$root/crates/engine/art/wide.png" \
    "$root/crates/gui/art/deep.svg" "$out/pictures/"
cp "$root/crates/engine/fonts/BarlowCondensed-Bold.ttf" "$root"/crates/gui/fonts/* "$out/fonts/"
