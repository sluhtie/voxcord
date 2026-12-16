#!/usr/bin/env bash
# Builds Voxcord.app and a drag-to-Applications DMG for Apple Silicon.
#
#   packaging/macos/build-dmg.sh            # -> dist/Voxcord-<version>-macos-arm64.dmg
#
# Signing: ad-hoc by default. Set MACOS_SIGN_IDENTITY to a "Developer ID Application" identity to
# sign for distribution (notarize the DMG afterwards with `xcrun notarytool`).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

VERSION="$(cargo metadata --no-deps --format-version 1 \
  | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="voxcord-app"))')"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
DIST="$ROOT/dist"
APP="$DIST/Voxcord.app"
DMG="$DIST/Voxcord-$VERSION-macos-arm64.dmg"
IDENTITY="${MACOS_SIGN_IDENTITY:--}"

cargo build --release --locked -p voxcord-launcher -p voxcord-app

rm -rf "$APP" "$DMG" "$DIST/dmg-staging"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$TARGET_DIR/release/voxcord-app" "$APP/Contents/MacOS/voxcord-app"
cp "$TARGET_DIR/release/voxcord" "$APP/Contents/MacOS/voxcord"
cp assets/app/Voxcord.icns "$APP/Contents/Resources/Voxcord.icns"
cp -R plugins themes "$APP/Contents/Resources/"
cp LICENSE "$APP/Contents/Resources/LICENSE.txt"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Voxcord</string>
  <key>CFBundleDisplayName</key><string>Voxcord</string>
  <key>CFBundleIdentifier</key><string>dev.voxcord.app</string>
  <key>CFBundleExecutable</key><string>voxcord-app</string>
  <key>CFBundleIconFile</key><string>Voxcord</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>Voxcord contributors · GPL-3.0-or-later</string>
</dict>
</plist>
PLIST

# Sign the inner executables first, then the bundle.
codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$APP/Contents/MacOS/voxcord"
codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$APP/Contents/MacOS/voxcord-app"
codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$APP"
codesign --verify --deep --strict "$APP"

mkdir -p "$DIST/dmg-staging"
cp -R "$APP" "$DIST/dmg-staging/"
ln -s /Applications "$DIST/dmg-staging/Applications"
hdiutil create -volname "Voxcord $VERSION" -srcfolder "$DIST/dmg-staging" -ov -format UDZO "$DMG" >/dev/null
rm -rf "$DIST/dmg-staging"

echo "Built $DMG"
