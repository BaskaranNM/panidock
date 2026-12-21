#!/usr/bin/env bash
# Build the Linux archive: the program, an icon, a launcher entry and an installer.
#
#   packaging/linux/package.sh BINARY OUTDIR NAME
set -euo pipefail
bin=$1 out=$2 name=$3
here=$(cd "$(dirname "$0")" && pwd)
root=$here/../..
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
dir=$work/$name
mkdir "$dir"
install -m 755 "$bin" "$dir/panidock"
install -m 644 "$root/assets/icon/panidock-512.png" "$dir/panidock.png"
install -m 644 "$here/panidock.desktop" "$dir/panidock.desktop"
install -m 755 "$here/install.sh" "$dir/install.sh"
cp "$root/README.md" "$dir/"
tar czf "$out/$name.tar.gz" -C "$work" "$name"
(cd "$out" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
ls -l "$out/$name.tar.gz"
