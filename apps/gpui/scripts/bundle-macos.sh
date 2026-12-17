#!/usr/bin/env bash
# Wrap target/release/rigel-gpui in a macOS .app bundle.
# Usage: scripts/bundle-macos.sh <out.app> <version> [display name] [bundle id]
# Run from apps/gpui. Used by .github/workflows/native-release.yml and for
# local test installs (e.g. a second "Rigel (Native)" next to the Electron app).
set -euo pipefail
APP="$1"
VERSION="$2"
NAME="${3:-Rigel}"
BUNDLE_ID="${4:-run.rigel.native}"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/rigel-gpui "$APP/Contents/MacOS/rigel-gpui"
cp ../desktop/build/icon.icns "$APP/Contents/Resources/Rigel.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$NAME</string>
  <key>CFBundleDisplayName</key><string>$NAME</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key><string>rigel-gpui</string>
  <key>CFBundleIconFile</key><string>Rigel</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist" >/dev/null
