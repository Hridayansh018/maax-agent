#!/bin/sh
# Installs MaaX for your account only. Undo with: ./install.sh --remove
set -eu
bin=$HOME/.local/bin
share=${XDG_DATA_HOME:-$HOME/.local/share}
if [ "${1:-}" = "--remove" ]; then
    rm -f "$bin/maax" "$bin/maax-desktop" "$share/applications/maax.desktop" \
        "$share/icons/hicolor/256x256/apps/maax.png"
    echo "MaaX was removed. Your settings and chats are still in ~/.maax"
    exit 0
fi
cd "$(dirname "$0")"
mkdir -p "$bin" "$share/applications" "$share/icons/hicolor/256x256/apps"
cp maax maax-desktop "$bin/"
chmod 755 "$bin/maax" "$bin/maax-desktop"
cp maax.png "$share/icons/hicolor/256x256/apps/"
cat > "$share/applications/maax.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=MaaX
Comment=AI agent for your PC
Exec="$bin/maax-desktop" %f
Icon=maax
Terminal=false
Categories=Development;Utility;
EOF
echo "MaaX is installed. Open it from your menu, or type maax in a terminal."
case ":$PATH:" in *":$bin:"*) ;; *) echo "Add $bin to your PATH first." ;; esac
