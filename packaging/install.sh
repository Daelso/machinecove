#!/bin/sh
# Installs MachineCove for the current user, or updates it. Nothing outside the home folder is touched.
#   curl -fsSL https://github.com/Daelso/machinecove/releases/latest/download/install.sh | sh
#   ... | sh -s -- --open       open it afterwards
#   ... | sh -s -- --remove     remove it again; games, settings and backups stay
set -eu

base="${MACHINECOVE_UPDATE_URL:-https://github.com/Daelso/machinecove/releases/latest/download}"
folder="$HOME/.local/bin"
program="$folder/machinecove"
id=io.github.daelso.machinecove

fail() {
    echo "MachineCove was not installed: $1" >&2
    exit 1
}

# In a function, so that a download cut off halfway runs nothing.
main() {
    open=no
    case "${1:-}" in
        "") ;;
        --open) open=yes ;;
        --remove)
            data="${XDG_DATA_HOME:-$HOME/.local/share}"
            # Not left to the program, which may be broken.
            rm -f "$program" "$program.previous" "$data/applications/$id.desktop" \
                "$data/icons/hicolor/256x256/apps/$id.png"
            echo "MachineCove is removed. Your games, and what is in Steam, stay as they are."
            echo "Its settings and backups are still in $data/machinecove."
            return
            ;;
        *) fail "unknown option $1" ;;
    esac

    [ "$(id -u)" != 0 ] || fail "run this as your normal user, without sudo"
    [ "$(uname -s)-$(uname -m)" = Linux-x86_64 ] || fail "it needs 64-bit Linux on an Intel or AMD processor"
    for tool in curl sha256sum mktemp; do
        command -v "$tool" >/dev/null || fail "the \"$tool\" command is missing"
    done

    mkdir -p "$folder"
    # In the same folder, so that the last step is a plain rename.
    new=$(mktemp -d "$folder/.machinecove-install.XXXXXX")
    trap 'rm -rf "$new"' EXIT
    trap 'exit 1' HUP INT TERM

    curl -fsSL --connect-timeout 20 --retry 2 -o "$new/latest.json" "$base/latest.json" || fail "the download failed. Are you online?"
    value() { sed -n "s/^ *\"$1\": *\"\{0,1\}\([A-Za-z0-9._-]*\)\"\{0,1\},\{0,1\}\$/\1/p" "$new/latest.json"; }
    file=$(value file)
    version=$(value version)
    sum=$(value sha256)
    [ -n "$file" ] && [ -n "$version" ] && [ -n "$sum" ] || fail "the release information could not be read"

    echo "Downloading MachineCove $version"
    curl -fL --connect-timeout 20 --retry 2 --progress-bar -o "$new/machinecove" "$base/$file" || fail "the download failed"
    echo "$sum  $new/machinecove" | sha256sum -c - >/dev/null 2>&1 || fail "the download is damaged. Try again"
    chmod 755 "$new/machinecove"
    "$new/machinecove" --version >/dev/null 2>&1 ||
        fail "it does not start on this system. It needs glibc 2.35 or newer, fontconfig and libudev"

    mv -f "$new/machinecove" "$program"
    "$program" launcher
    echo
    echo "MachineCove $version is installed. You find it in the start menu, under Games."
    if [ "$open" = yes ]; then
        setsid "$program" >/dev/null 2>&1 </dev/null &
    else
        echo "Or start it from here: $program"
    fi
}

main "$@"
