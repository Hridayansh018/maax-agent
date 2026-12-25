#!/usr/bin/env bash
# Makes a .deb and a .tar.gz from the built programs.
# Usage: linux.sh VERSION FOLDER_WITH_PROGRAMS OUTPUT_FOLDER
set -euo pipefail
version=$1 programs=$2 out=$3
here=$(cd "$(dirname "$0")/.." && pwd)
arch=$(uname -m)
case $arch in x86_64) deb=amd64 ;; aarch64) deb=arm64 ;; *) echo "unknown processor $arch"; exit 1 ;; esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

root=$work/maax_$version
install -Dm755 "$programs/maax" "$root/usr/bin/maax"
install -Dm755 "$programs/maax-desktop" "$root/usr/bin/maax-desktop"
install -Dm644 "$here/desktop/assets/logo.svg" "$root/usr/share/icons/hicolor/scalable/apps/maax.svg"
install -Dm644 "$here/desktop/assets/icon.png" "$root/usr/share/icons/hicolor/256x256/apps/maax.png"
install -Dm644 "$here/LICENSE" "$root/usr/share/doc/maax/copyright"
install -Dm644 /dev/stdin "$root/usr/share/applications/maax.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=MaaX
Comment=AI agent for your PC
Exec=maax-desktop %f
Icon=maax
Terminal=false
Categories=Development;Utility;
MimeType=inode/directory;
EOF
install -Dm644 /dev/stdin "$root/DEBIAN/control" <<EOF
Package: maax
Version: $version
Architecture: $deb
Maintainer: MaaX contributors
Section: utils
Priority: optional
Depends: libc6 (>= 2.39), libssl3 | libssl3t64, libgl1, libxkbcommon0, libxkbcommon-x11-0, libxcb1, libxcb-randr0, libdbus-1-3, libpipewire-0.3-0 | libpipewire-0.3-0t64
Recommends: ffmpeg, xdg-desktop-portal
Description: AI agent for your PC
 Chats, edits files, runs commands, looks at images and drives video pipelines,
 with the AI models you choose.
EOF
mkdir -p "$out"
dpkg-deb --build --root-owner-group "$root" "$out/MaaX-$version-linux-$deb.deb"

tar=$work/MaaX-$version
mkdir "$tar"
cp "$programs/maax" "$programs/maax-desktop" "$here/LICENSE" "$here/README.md" "$tar/"
cp "$here/desktop/assets/icon.png" "$tar/maax.png"
cp "$here/packaging/install.sh" "$tar/"
tar -C "$work" -czf "$out/MaaX-$version-linux-$arch.tar.gz" "MaaX-$version"
