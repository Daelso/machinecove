#!/bin/sh
# MachineCove closes and starts Steam, changes between Gaming and Desktop Mode, and looks at running games.
# None of that is possible from inside a sandbox, so this starts the program outside it.
files=$(sed -n 's/^app-path=//p' /.flatpak-info)
exec flatpak-spawn --host --watch-bus --directory="$HOME" "$files/libexec/machinecove" "$@"
