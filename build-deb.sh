#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
PKG_NAME="hyperconnect-gpui"
PKG_VER="0.1.0"
ARCH="$(dpkg --print-architecture 2>/dev/null || uname -m)"
RAW_ARCH="${TARGET_ARCH:-$(uname -m)}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch) RAW_ARCH="$2"; shift 2 ;;
    --arch=*) RAW_ARCH="${1#*=}"; shift ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
  esac
done

case "$RAW_ARCH" in
  x86_64|amd64|x64) REQUESTED="amd64" ;;
  aarch64|arm64) REQUESTED="arm64" ;;
  *) echo "Unsupported architecture: $RAW_ARCH" >&2; exit 1 ;;
esac

HOST_ARCH="$(uname -m)"
case "$HOST_ARCH" in
  x86_64|amd64) HOST_DEB="amd64" ;;
  aarch64|arm64) HOST_DEB="arm64" ;;
  *) echo "Unsupported host architecture: $HOST_ARCH" >&2; exit 1 ;;
esac

if [[ "$REQUESTED" != "$HOST_DEB" ]]; then
  echo "Error: native packaging only: requested $REQUESTED on $HOST_DEB host." >&2
  echo "Build on the target architecture (WebKitGTK/GTK3 are native dependencies)." >&2
  exit 1
fi
ARCH="$HOST_DEB"

echo "==> Building GPUI client, login helper and continuity daemon"
cd "$DIR"
cargo build --release -p hyperconnect-gpui -p xiaomi-login-webkit -p mi-continuity-linux

STAGE="$(mktemp -d /tmp/hyperconnect-gpui-deb.XXXXXX)"
trap 'rm -rf "$STAGE"' EXIT
ROOT="$STAGE/root"
mkdir -p "$ROOT/DEBIAN" "$ROOT/opt/hyperconnect-gpui" \
  "$ROOT/usr/bin" "$ROOT/usr/share/applications" \
  "$ROOT/usr/share/icons/hicolor/scalable/apps" \
  "$ROOT/usr/share/icons/hicolor/256x256/apps" \
  "$ROOT/usr/share/licenses/hyperconnect-gpui"

install -Dm755 target/release/hyperconnect-gpui "$ROOT/opt/hyperconnect-gpui/hyperconnect-gpui"
install -Dm755 target/release/xiaomi-login-webkit "$ROOT/opt/hyperconnect-gpui/xiaomi-login-webkit"
install -Dm755 target/release/mi-continuity-linux "$ROOT/opt/hyperconnect-gpui/mi-continuity-linux"
install -Dm644 LICENSE "$ROOT/usr/share/licenses/hyperconnect-gpui/LICENSE"
install -Dm644 assets/hyperconnect-gpui.svg "$ROOT/usr/share/icons/hicolor/scalable/apps/hyperconnect-gpui.svg"
install -Dm644 assets/hyperconnect-gpui.png "$ROOT/usr/share/icons/hicolor/256x256/apps/hyperconnect-gpui.png"

cat > "$ROOT/usr/bin/hyperconnect-gpui" <<'WRAPPER'
#!/usr/bin/env bash
exec /opt/hyperconnect-gpui/hyperconnect-gpui "$@"
WRAPPER
chmod 0755 "$ROOT/usr/bin/hyperconnect-gpui"

cat > "$ROOT/usr/share/applications/hyperconnect-gpui.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=HyperConnect (GPUI)
GenericName=Xiaomi HyperConnect client
Comment=File transfer and clipboard continuity with HyperOS devices
Exec=/usr/bin/hyperconnect-gpui
Icon=hyperconnect-gpui
Terminal=false
Categories=Utility;Network;
StartupWMClass=hyperconnect-gpui
DESKTOP
chmod 0644 "$ROOT/usr/share/applications/hyperconnect-gpui.desktop"

cat > "$ROOT/DEBIAN/control" <<CONTROL
Package: $PKG_NAME
Version: $PKG_VER
Section: utils
Priority: optional
Architecture: $ARCH
Maintainer: HyperConnect GPUI contributors
Depends: libc6, libgtk-3-0, libwebkit2gtk-4.1-0, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libx11-6, libvulkan1, libegl1, libgbm1, libdrm2, libasound2 | libasound2t64, libnotify4, libsecret-1-0, xdg-utils, fontconfig, ca-certificates
Recommends: fonts-noto-cjk
Description: Xiaomi HyperConnect continuity client for Linux
 Native GPUI client for Xiaomi HyperConnect: account login, LAN device
 discovery, two-way file transfer and cross-device clipboard.
CONTROL

cat > "$ROOT/DEBIAN/postinst" <<'POSTINST'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t /usr/share/icons/hicolor || true
fi
POSTINST
chmod 0755 "$ROOT/DEBIAN/postinst"

cat > "$ROOT/DEBIAN/prerm" <<'PRERM'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
PRERM
chmod 0755 "$ROOT/DEBIAN/prerm"

OUT="$DIR/${PKG_NAME}_${PKG_VER}_${ARCH}.deb"
dpkg-deb --build --root-owner-group "$ROOT" "$OUT" >/dev/null
echo "Built: $OUT"
