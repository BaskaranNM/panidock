#!/bin/sh
# Install Panidock for the current user: the program, its icon and a launcher entry.
# Everything goes under ~/.local; run `./install.sh --uninstall` to remove it again.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
prefix=${PREFIX:-$HOME/.local}
bin=$prefix/bin/panidock
desk=$prefix/share/applications/panidock.desktop
icon=$prefix/share/icons/hicolor/512x512/apps/panidock.png

if [ "${1:-}" = "--uninstall" ]; then
  rm -f "$bin" "$desk" "$icon"
  echo "removed Panidock from $prefix"
  exit 0
fi

mkdir -p "$prefix/bin" "$prefix/share/applications" "$prefix/share/icons/hicolor/512x512/apps"
install -m 755 "$here/panidock" "$bin"
install -m 644 "$here/panidock.png" "$icon"
sed "s|@BIN@|$bin|" "$here/panidock.desktop" > "$desk"
chmod 644 "$desk"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$prefix/share/applications" || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$prefix/share/icons/hicolor" || true
echo "installed Panidock to $bin"
case ":$PATH:" in *":$prefix/bin:"*) ;; *) echo "note: $prefix/bin is not on your PATH" ;; esac
