#!/bin/sh
# Builds Spotty and wraps it in Spotty.app, so it starts like any Mac app
# (from Finder, Launchpad or the Dock) instead of in a Terminal window.
#
#   scripts/bundle-mac.sh            -> target/release/Spotty.app
#   scripts/bundle-mac.sh --install  -> also copies it to /Applications
set -eu

cd "$(dirname "$0")/.."
cargo build --release -p spotty-app

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
APP=target/release/Spotty.app

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/spotty "$APP/Contents/MacOS/Spotty"
cp crates/spotty-app/assets/spotty.icns "$APP/Contents/Resources/Spotty.icns"
cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>Spotty</string>
    <key>CFBundleDisplayName</key>
    <string>Spotty</string>
    <key>CFBundleIdentifier</key>
    <string>app.spotty</string>
    <key>CFBundleExecutable</key>
    <string>Spotty</string>
    <key>CFBundleIconFile</key>
    <string>Spotty</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$VERSION</string>
    <key>CFBundleVersion</key>
    <string>$VERSION</string>
    <key>LSMinimumSystemVersion</key>
    <string>11.0</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.utilities</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

# Not signed with a Developer ID yet: an ad-hoc signature keeps macOS from
# calling the app damaged, and Full Disk Access sticks to it.
codesign --force --deep --sign - "$APP"

echo "Built $APP"
if [ "${1:-}" = "--install" ]; then
    rm -rf /Applications/Spotty.app
    cp -R "$APP" /Applications/
    echo "Installed /Applications/Spotty.app"
fi
