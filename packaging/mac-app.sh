#!/bin/bash
# Makes dist/masterbrain-mac.zip with an app for both kinds of Mac, and the bare
# program that updates bring, target/masterbrain-mac. Run on a Mac.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=dist/masterbrain.app
rm -rf "$app" && mkdir -p "$app/Contents/MacOS"
lipo -create "$@" -output "$app/Contents/MacOS/masterbrain"
cp "$app/Contents/MacOS/masterbrain" target/masterbrain-mac
codesign --force --sign - target/masterbrain-mac
codesign --verify --strict --verbose=2 target/masterbrain-mac
icons=$(mktemp -d)/masterbrain.iconset
mkdir -p "$icons" "$app/Contents/Resources"
for s in 16 32 128 256 512; do
  sips -z $s $s packaging/icon.png --out "$icons/icon_${s}x$s.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) packaging/icon.png --out "$icons/icon_${s}x$s@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/masterbrain.icns"
cat > "$app/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>io.github.tonyyy1122.masterbrain</string>
<key>CFBundleName</key><string>masterbrain</string>
<key>CFBundleExecutable</key><string>masterbrain</string>
<key>CFBundleIconFile</key><string>masterbrain</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>12.0</string>
<key>LSUIElement</key><true/>
</dict></plist>
P
# Signed for this machine only. Without an Apple developer account, other Macs
# ask before opening it the first time.
codesign --force --sign - "$app"
codesign --verify --strict --verbose=2 "$app"
ditto -c -k --keepParent "$app" dist/masterbrain-mac.zip
rm -rf "$app"
