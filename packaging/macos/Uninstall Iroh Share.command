#!/bin/sh
set -eu
if [ "$(id -u)" -eq 0 ]; then
    echo 'Run this uninstaller as your own user, without sudo.' >&2
    exit 1
fi
if [ "${1:-}" != '--yes' ]; then
    printf 'Close Iroh Share before continuing. Remove the app and background login agent? Your saved data and files will be kept. [y/N] '
    read -r answer
    case "$answer" in y|Y|yes|YES) ;; *) exit 0 ;; esac
fi
app="$HOME/Applications/Iroh Share.app"
cli="$app/Contents/MacOS/iroh-share"
# Exit code 4 means that no service is installed.
status=0
"$cli" service status --user >/dev/null || status=$?
if [ "$status" -ne 4 ]; then
    "$cli" service uninstall --user --yes
fi
# Remove only the installed app and its own uninstaller, never user data.
/bin/rm -rf "$app"
/bin/rm -f "$HOME/Applications/Uninstall Iroh Share.command"
printf 'Iroh Share has been uninstalled. Your data and settings have been kept.\n'
