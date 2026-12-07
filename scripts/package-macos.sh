#!/usr/bin/env bash
# Build Flint.app and a DMG.
#
# The bundle matters for more than tidiness: a bare binary has no
# Info.plist, so macOS treats it as an unclassified process. LSUIElement,
# the bundle identifier and the version all live in the plist, and
# Gatekeeper will not sign or notarise a loose executable.
set -euo pipefail

VERSION="${1:-1.0.0}"
TARGET_DIR="${2:-target/release}"
OUT_DIR="${3:-dist}"

APP="$OUT_DIR/Flint.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$TARGET_DIR/flint" "$APP/Contents/MacOS/flint"
chmod +x "$APP/Contents/MacOS/flint"

sed "s/__VERSION__/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"

# The bundle icon. Regenerate with scripts/build-icons.sh; the committed .icns
# is rendered from the brand SVG, because the PNGs shipped with the brand pack
# carried an export watermark.
cp packaging/icons/icon-dark.icns "$APP/Contents/Resources/icon.icns"

# Ad-hoc signature so the bundle is internally consistent. This is NOT a
# distribution signature: shipping to other machines needs a Developer ID and
# notarisation, otherwise Gatekeeper blocks the first launch.
codesign --force --deep --sign - "$APP" 2>/dev/null || \
    echo "warning: ad-hoc codesign failed; the bundle will still run locally"

# DMG
DMG="$OUT_DIR/Flint-$VERSION.dmg"
rm -f "$DMG"
STAGE="$OUT_DIR/dmg-stage"
rm -rf "$STAGE"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"

hdiutil create -volname "Flint" -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
rm -rf "$STAGE"

echo "built $APP"
echo "built $DMG"
