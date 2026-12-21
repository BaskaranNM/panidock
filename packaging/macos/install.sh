#!/bin/sh
# Install the latest Panidock into Applications without the "unidentified developer" prompt.
#
#   sh install.sh [TAG]          # e.g. v0.1.1; the latest release by default
#
# macOS only warns about files that carry the quarantine mark, which browsers add. This script
# downloads with gh or curl (no mark), verifies the SHA-256, and clears the mark on what it copies.
# Environment: PANIDOCK_BIN (where the panidock command is linked, ~/.local/bin), APPLICATIONS (install folder; /Applications, or ~/Applications when that is not writable), PANIDOCK_DMG (use this local .dmg).
set -eu

repo=BaskaranNM/panidock
dest=${APPLICATIONS:-/Applications}
if [ -z "${APPLICATIONS:-}" ] && [ ! -w /Applications ]; then dest=$HOME/Applications; fi
tag=${1:-}
case "$(uname -m)" in arm64) arch=arm64 ;; x86_64) arch=x64 ;; *) echo "unsupported CPU: $(uname -m)" >&2; exit 1 ;; esac

work=$(mktemp -d)
mp=
cleanup() { [ -n "$mp" ] && hdiutil detach -quiet "$mp" 2>/dev/null || true; rm -rf "$work"; }
trap cleanup EXIT

if [ -n "${PANIDOCK_DMG:-}" ]; then
  dmg=$PANIDOCK_DMG
else
  pattern="panidock-*-macos-$arch.dmg"
  if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
    gh release download $tag --repo "$repo" --pattern "$pattern*" --dir "$work"
  else
    api=https://api.github.com/repos/$repo/releases/${tag:+tags/$tag}${tag:-latest}
    urls=$(curl -fsSL "$api" | grep -o '"browser_download_url": *"[^"]*macos-'"$arch"'.dmg[^"]*"' | sed 's/.*"\(http[^"]*\)"/\1/') ||
      { echo "could not read the release (a private repository needs 'gh auth login')" >&2; exit 1; }
    for u in $urls; do curl -fsSL "$u" -o "$work/$(basename "$u")"; done
  fi
  dmg=$(ls "$work"/$pattern 2>/dev/null | head -1)
  [ -n "$dmg" ] || { echo "no macOS $arch disk image in that release" >&2; exit 1; }
  if [ -f "$dmg.sha256" ]; then (cd "$work" && shasum -a 256 -c "$(basename "$dmg").sha256" >/dev/null) || { echo "checksum mismatch" >&2; exit 1; }; fi
fi

mp=$(hdiutil attach -nobrowse -readonly "$dmg" | awk -F'\t' 'END{print $NF}')
[ -d "$mp/Panidock.app" ] || { echo "no Panidock.app in the disk image" >&2; exit 1; }
mkdir -p "$dest"
rm -rf "$dest/Panidock.app"
ditto "$mp/Panidock.app" "$dest/Panidock.app"
xattr -dr com.apple.quarantine "$dest/Panidock.app" 2>/dev/null || true
echo "installed $dest/Panidock.app"

# The same binary is the command line tool: put it on the PATH.
bindir=${PANIDOCK_BIN:-$HOME/.local/bin}
mkdir -p "$bindir"
ln -sf "$dest/Panidock.app/Contents/MacOS/panidock" "$bindir/panidock"
echo "linked $bindir/panidock"
case ":$PATH:" in *":$bindir:"*) ;; *) echo "note: add $bindir to your PATH to use the panidock command" ;; esac
