#!/bin/sh
# Makes the signed Flatpak repository and the website, as a folder for GitHub Pages. Runs inside the image from the Dockerfile.
# Usage: build.sh <program> <folder with the signing key> <folder to write>
set -eu
program=$1 keys=$2 out=$3
id=io.github.daelso.machinecove
here=$(dirname "$0")
site=https://daelso.github.io/machinecove

# A copy, because gpg writes next to its keys.
export GNUPGHOME=/tmp/keys
cp -R "$keys" "$GNUPGHOME" && chmod 700 "$GNUPGHOME"
key=$(gpg --batch --list-secret-keys --with-colons | awk -F: '$1 == "fpr" { print $10; exit }')

app=/tmp/app
install -Dm644 "$here/metadata" "$app/metadata"
install -Dm755 "$here/machinecove.sh" "$app/files/bin/machinecove"
install -Dm755 "$program" "$app/files/libexec/machinecove"
install -Dm644 "$here/../../crates/engine/art/icon.png" "$app/files/share/icons/hicolor/256x256/apps/$id.png"
install -Dm644 "$here/../$id.desktop" "$app/files/share/applications/$id.desktop"
install -Dm644 "$here/../$id.metainfo.xml" "$app/files/share/metainfo/$id.metainfo.xml"
install -Dm644 "$here/../../LICENSE" "$app/files/share/licenses/$id/LICENSE"
install -Dm644 -t "$app/files/share/licenses/$id/inno" "$here"/../../vendor/inno/LICENSE-*.md
appstreamcli validate --no-net "$here/../$id.metainfo.xml"
appstreamcli compose --prefix=/ --origin=$id --components=$id --result-root="$app/files" \
    --data-dir="$app/files/share/app-info/xmls" --icons-dir="$app/files/share/app-info/icons/flatpak" "$app/files"

# What the desktop sees. Flatpak itself puts `flatpak run` into the command when it installs this.
mkdir -p "$app/export/share"
cp -R "$app/files/share/applications" "$app/files/share/icons" "$app/files/share/metainfo" "$app/export/share/"

rm -rf "$out/repo"
mkdir -p "$out"
flatpak build-export --disable-sandbox --gpg-sign="$key" --subject="MachineCove" "$out/repo" "$app" stable
flatpak build-update-repo --gpg-sign="$key" --title="MachineCove" --default-branch=stable "$out/repo"

public=$(gpg --batch --export "$key" | base64 -w0)
cat > "$out/machinecove.flatpakref" <<REF
[Flatpak Ref]
Title=MachineCove
Name=$id
Branch=stable
Url=$site/repo/
SuggestRemoteName=machinecove
Homepage=https://github.com/Daelso/machinecove
Icon=https://raw.githubusercontent.com/Daelso/machinecove/main/crates/engine/art/icon.png
RuntimeRepo=https://dl.flathub.org/repo/flathub.flatpakrepo
IsRuntime=false
GPGKey=$public
REF
"$here/../site.sh" "$out"
touch "$out/.nojekyll"
