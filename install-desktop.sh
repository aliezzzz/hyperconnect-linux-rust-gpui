#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
DESKTOP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
PNG_ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/256x256/apps"
mkdir -p "$DESKTOP_DIR" "$ICON_DIR" "$PNG_ICON_DIR"
install -m644 "$DIR/assets/hyperconnect-gpui.svg" "$ICON_DIR/hyperconnect-gpui.svg"
install -m644 "$DIR/assets/hyperconnect-gpui.png" "$PNG_ICON_DIR/hyperconnect-gpui.png"

cat > "$DESKTOP_DIR/hyperconnect-gpui.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=HyperConnect (GPUI)
GenericName=Xiaomi HyperConnect client
Comment=File transfer and clipboard continuity with HyperOS devices
Exec="$DIR/launch.sh"
Icon=hyperconnect-gpui
Terminal=false
Categories=Utility;Network;
StartupWMClass=hyperconnect-gpui
EOF
chmod 0755 "$DESKTOP_DIR/hyperconnect-gpui.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$DESKTOP_DIR" || true
fi
echo "Installed desktop entry: $DESKTOP_DIR/hyperconnect-gpui.desktop"
