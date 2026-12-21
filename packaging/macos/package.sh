#!/usr/bin/env bash
# Build Panidock.app and a disk image from a release binary.
#
#   packaging/macos/package.sh BINARY VERSION OUTDIR NAME
#
# Writes OUTDIR/NAME.dmg and OUTDIR/NAME.dmg.sha256.
#
# Signing is chosen by the environment:
#   APPLE_SIGNING_IDENTITY   a "Developer ID Application: ..." identity in the keychain. Without it
#                            the app is only ad-hoc signed, and macOS asks the user to approve it.
#   APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD
#                            with an identity, the app and the image are also notarized and stapled,
#                            which is what lets any Mac open them without a warning.
set -euo pipefail

bin=$1 version=${2#v} out=$3 name=$4
here=$(cd "$(dirname "$0")" && pwd)
root=$here/../..
identity=${APPLE_SIGNING_IDENTITY:--}
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

app=$work/dmg/Panidock.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/panidock"
chmod 755 "$app/Contents/MacOS/panidock"
cp "$root/assets/icon/panidock.icns" "$app/Contents/Resources/panidock.icns"
sed "s/@VERSION@/$version/g" "$here/Info.plist.in" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist" >/dev/null

notarize() { # a .zip or .dmg
  xcrun notarytool submit "$1" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" \
    --password "$APPLE_APP_PASSWORD" --wait
}
notarizing=false
if [ "$identity" != - ] && [ -n "${APPLE_ID:-}" ] && [ -n "${APPLE_TEAM_ID:-}" ] && [ -n "${APPLE_APP_PASSWORD:-}" ]; then
  notarizing=true
fi

if [ "$identity" = - ]; then
  echo "signing ad-hoc: macOS will ask the user to approve the app on first open"
  codesign --force --deep --sign - "$app"
else
  codesign --force --deep --options runtime --timestamp --sign "$identity" "$app"
fi
codesign --verify --deep --strict "$app"

if $notarizing; then
  ditto -c -k --keepParent "$app" "$work/notarize.zip"
  notarize "$work/notarize.zip"
  xcrun stapler staple "$app"
fi

ln -s /Applications "$work/dmg/Applications"
dmg=$out/$name.dmg
rm -f "$dmg"
hdiutil create -quiet -volname Panidock -srcfolder "$work/dmg" -fs HFS+ -format UDZO "$dmg"
if [ "$identity" != - ]; then
  codesign --force --timestamp --sign "$identity" "$dmg"
fi
if $notarizing; then
  notarize "$dmg"
  xcrun stapler staple "$dmg"
fi
(cd "$out" && shasum -a 256 "$name.dmg" > "$name.dmg.sha256")
ls -l "$dmg"
