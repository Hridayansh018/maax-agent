#!/usr/bin/env bash
# Makes MaaX.app inside a .dmg from the built programs.
# Usage: macos.sh VERSION FOLDER_WITH_PROGRAMS OUTPUT_FOLDER
set -euo pipefail
version=$1 programs=$2 out=$3
here=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app=$work/disk/MaaX.app/Contents
mkdir -p "$app/MacOS" "$app/Resources" "$out"
# The app looks for the terminal program beside itself.
cp "$programs/maax-desktop" "$programs/maax" "$app/MacOS/"
chmod 755 "$app/MacOS/"*

icons=$work/maax.iconset
mkdir "$icons"
for size in 16 32 128 256 512; do
    sips -z $size $size "$here/desktop/assets/logo-1024.png" --out "$icons/icon_${size}x$size.png" > /dev/null
    twice=$((size * 2))
    sips -z $twice $twice "$here/desktop/assets/logo-1024.png" --out "$icons/icon_${size}x$size@2x.png" > /dev/null
done
iconutil -c icns "$icons" -o "$app/Resources/maax.icns"
cat > "$app/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>MaaX</string>
<key>CFBundleIdentifier</key><string>org.maax.desktop</string>
<key>CFBundleExecutable</key><string>maax-desktop</string>
<key>CFBundleIconFile</key><string>maax</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
EOF
# Macs with Apple processors run nothing that is not signed at all. This is a
# signature without a name: macOS still warns when the app is first opened.
codesign --force --deep --sign - "$work/disk/MaaX.app"
ln -s /Applications "$work/disk/Applications"
cat > "$work/disk/Use maax in Terminal.txt" <<'EOF'
Drag MaaX to Applications. To type maax in Terminal, run this once:

sudo mkdir -p /usr/local/bin && sudo ln -sf /Applications/MaaX.app/Contents/MacOS/maax /usr/local/bin/maax
EOF
hdiutil create -volname MaaX -srcfolder "$work/disk" -ov -format UDZO \
    "$out/MaaX-$version-macos-$(uname -m).dmg" > /dev/null
