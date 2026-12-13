#!/bin/sh
# Builds Spotty and wraps it in Spotty.app, so it starts like any Mac app
# (from Finder, Launchpad or the Dock) instead of in a Terminal window.
#
#   scripts/bundle-mac.sh              -> target/release/Spotty.app
#   scripts/bundle-mac.sh --arch intel -> the same, for one chip: apple-silicon or intel
#   scripts/bundle-mac.sh --universal  -> the same, for both in one (twice the size)
#   scripts/bundle-mac.sh --dmg        -> also a disk image, target/release/Spotty-<version>.dmg
#                                         (Spotty-<version>-macos-<arch>.dmg with --arch)
#   scripts/bundle-mac.sh --install    -> also copies it to /Applications
# Options combine: a release ships --arch apple-silicon --dmg and --arch intel --dmg.
set -eu

cd "$(dirname "$0")/.."

UNIVERSAL=no
ARCH=
DMG=no
INSTALL=no
while [ $# -gt 0 ]; do
    case "$1" in
        --arch) [ $# -ge 2 ] || { echo "--arch takes apple-silicon or intel" >&2; exit 2; }; ARCH=$2; shift ;;
        --universal) UNIVERSAL=yes ;;
        --dmg) DMG=yes ;;
        --install) INSTALL=yes ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

case "$ARCH" in
    "") ;;
    apple-silicon) TARGET=aarch64-apple-darwin ;;
    intel) TARGET=x86_64-apple-darwin ;;
    *) echo "--arch takes apple-silicon or intel" >&2; exit 2 ;;
esac

if [ "$UNIVERSAL" = yes ]; then
    # Both halves, joined into one binary.
    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    cargo build --release -p spotty-app --target aarch64-apple-darwin
    cargo build --release -p spotty-app --target x86_64-apple-darwin
    BIN=target/release/spotty-universal
    mkdir -p target/release
    lipo -create -output "$BIN" \
        target/aarch64-apple-darwin/release/spotty \
        target/x86_64-apple-darwin/release/spotty
elif [ -n "$ARCH" ]; then
    rustup target add "$TARGET"
    cargo build --release -p spotty-app --target "$TARGET"
    BIN="target/$TARGET/release/spotty"
else
    cargo build --release -p spotty-app
    BIN=target/release/spotty
fi

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
APP=target/release/Spotty.app

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/Spotty"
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
if [ "$DMG" = yes ]; then
    # The app next to a link to Applications: drag one onto the other.
    STAGE=target/release/dmg
    IMAGE="target/release/Spotty-$VERSION${ARCH:+-macos-$ARCH}.dmg"
    rm -rf "$STAGE" "$IMAGE"
    mkdir -p "$STAGE"
    cp -R "$APP" "$STAGE/"
    ln -s /Applications "$STAGE/Applications"
    hdiutil create -volname Spotty -srcfolder "$STAGE" -fs HFS+ -format UDZO -ov "$IMAGE"
    rm -rf "$STAGE"
    echo "Built $IMAGE"
fi
if [ "$INSTALL" = yes ]; then
    rm -rf /Applications/Spotty.app
    cp -R "$APP" /Applications/
    echo "Installed /Applications/Spotty.app"
fi
