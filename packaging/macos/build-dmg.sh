#!/usr/bin/env bash
# Builds Voxcord.app and a drag-to-Applications DMG for Apple Silicon.
#
#   packaging/macos/build-dmg.sh            # -> dist/Voxcord-<version>-macos-arm64.dmg
#
# Signing: ad-hoc by default. Set MACOS_SIGN_IDENTITY to a "Developer ID Application" identity to
# sign for distribution (notarize the DMG afterwards with `xcrun notarytool`).
#
# Releases are signed with Voxcord's own self-signed certificate: set MACOS_SIGN_P12 (path to the
# .p12) and MACOS_SIGN_P12_PASSWORD. Every build then has the same code identity, so macOS keeps
# the permissions the user granted (Full Disk Access, microphone, …) across Voxcord updates; with
# ad-hoc signing, each build is a "new app" to macOS. The certificate lives in a temporary keychain.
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

KEYCHAIN_ARGS=()
if [[ -n "${MACOS_SIGN_P12:-}" ]]; then
  mkdir -p "$DIST"
  KEYCHAIN="$DIST/voxcord-signing.keychain-db"
  KEYCHAIN_PW="$(/usr/bin/openssl rand -hex 16)"
  rm -f "$KEYCHAIN"
  security create-keychain -p "$KEYCHAIN_PW" "$KEYCHAIN"
  # Put it on the search list for this build (codesign looks identities up there), restore after.
  OLD_KEYCHAINS=()
  while IFS= read -r kc; do
    kc="${kc//\"/}"; kc="${kc#"${kc%%[![:space:]]*}"}"
    [[ -n "$kc" ]] && OLD_KEYCHAINS+=("$kc")
  done < <(security list-keychains -d user)
  cleanup_keychain() {
    security list-keychains -d user -s ${OLD_KEYCHAINS[@]+"${OLD_KEYCHAINS[@]}"} || true
    security delete-keychain "$KEYCHAIN" 2>/dev/null || true
  }
  trap cleanup_keychain EXIT
  security list-keychains -d user -s "$KEYCHAIN" ${OLD_KEYCHAINS[@]+"${OLD_KEYCHAINS[@]}"}
  security set-keychain-settings "$KEYCHAIN"
  security unlock-keychain -p "$KEYCHAIN_PW" "$KEYCHAIN"
  security import "$MACOS_SIGN_P12" -k "$KEYCHAIN" -f pkcs12 -P "${MACOS_SIGN_P12_PASSWORD:-}" -T /usr/bin/codesign
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KEYCHAIN_PW" "$KEYCHAIN" >/dev/null
  security find-identity "$KEYCHAIN"
  # Sign by SHA-1 hash: the self-signed certificate is not "trusted", so name lookups can fail.
  IDENTITY="${MACOS_SIGN_IDENTITY:-$(security find-identity "$KEYCHAIN" | awk '/"Voxcord Self-Signed Code Signing"/ { print $2; exit }')}"
  [[ -n "$IDENTITY" ]] || { echo "Voxcord signing identity not found in $MACOS_SIGN_P12" >&2; exit 1; }
  KEYCHAIN_ARGS=(--keychain "$KEYCHAIN")
fi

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
  <!-- Voxcord starts Discord, so macOS asks for Discord's permissions in Voxcord's name and needs
       these texts (without them, Discord's microphone/camera requests are refused). -->
  <key>NSMicrophoneUsageDescription</key><string>Discord (started by Voxcord) needs your microphone so you can talk in voice channels and calls.</string>
  <key>NSCameraUsageDescription</key><string>Discord (started by Voxcord) needs your camera so you can turn on video in calls.</string>
  <key>NSScreenCaptureUsageDescription</key><string>Discord (started by Voxcord) needs to record your screen to share it with Go Live.</string>
</dict>
</plist>
PLIST

# Hardened runtime: allow microphone and camera for the Discord that Voxcord starts.
ENTITLEMENTS="$DIST/voxcord.entitlements"
cat > "$ENTITLEMENTS" <<ENT
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.device.audio-input</key><true/>
  <key>com.apple.security.device.camera</key><true/>
</dict>
</plist>
ENT

# Sign the inner executables first, then the bundle.
codesign --force --options runtime --timestamp=none ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --sign "$IDENTITY" "$APP/Contents/MacOS/voxcord"
codesign --force --options runtime --timestamp=none ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --entitlements "$ENTITLEMENTS" --sign "$IDENTITY" "$APP/Contents/MacOS/voxcord-app"
codesign --force --options runtime --timestamp=none ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --entitlements "$ENTITLEMENTS" --sign "$IDENTITY" "$APP"
rm -f "$ENTITLEMENTS"
codesign --verify --deep --strict "$APP"

mkdir -p "$DIST/dmg-staging"
cp -R "$APP" "$DIST/dmg-staging/"
ln -s /Applications "$DIST/dmg-staging/Applications"
hdiutil create -volname "Voxcord $VERSION" -srcfolder "$DIST/dmg-staging" -ov -format UDZO "$DMG" >/dev/null
rm -rf "$DIST/dmg-staging"

echo "Built $DMG"
