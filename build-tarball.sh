#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
PKG_VER="0.1.0"
RAW_ARCH="${TARGET_ARCH:-$(uname -m)}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch) RAW_ARCH="$2"; shift 2 ;;
    --arch=*) RAW_ARCH="${1#*=}"; shift ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
  esac
done

case "$RAW_ARCH" in
  x86_64|amd64|x64) TAR_ARCH="linux-x64" ;;
  aarch64|arm64) TAR_ARCH="linux-arm64" ;;
  *) echo "Unsupported architecture: $RAW_ARCH" >&2; exit 1 ;;
esac

HOST_ARCH="$(uname -m)"
case "$HOST_ARCH" in
  x86_64|amd64) HOST_TAR="linux-x64" ;;
  aarch64|arm64) HOST_TAR="linux-arm64" ;;
  *) echo "Unsupported host architecture: $HOST_ARCH" >&2; exit 1 ;;
esac
if [[ "$TAR_ARCH" != "$HOST_TAR" ]]; then
  echo "Error: native packaging only: requested $TAR_ARCH on $HOST_TAR host." >&2
  exit 1
fi

cd "$DIR"
cargo build --release -p hyperconnect-gpui -p xiaomi-login-webkit -p mi-continuity-linux

BUNDLE="hyperconnect-gpui-${PKG_VER}-${TAR_ARCH}"
STAGE="$(mktemp -d /tmp/hyperconnect-gpui-tar.XXXXXX)"
trap 'rm -rf "$STAGE"' EXIT
OUT="$STAGE/$BUNDLE"
mkdir -p "$OUT/icons"

install -m755 target/release/hyperconnect-gpui "$OUT/hyperconnect-gpui"
install -m755 target/release/xiaomi-login-webkit "$OUT/xiaomi-login-webkit"
install -m755 target/release/mi-continuity-linux "$OUT/mi-continuity-linux"
install -m644 LICENSE "$OUT/LICENSE"
install -m644 assets/hyperconnect-gpui.svg "$OUT/icons/hyperconnect-gpui.svg"
install -m644 assets/hyperconnect-gpui.png "$OUT/icons/hyperconnect-gpui.png"

cat > "$OUT/launch.sh" <<'LAUNCH'
#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
exec "$DIR/hyperconnect-gpui" "$@"
LAUNCH
chmod 0755 "$OUT/launch.sh"

cat > "$OUT/install-desktop.sh" <<'INSTALL'
#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
DESKTOP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
mkdir -p "$DESKTOP_DIR" "$ICON_DIR"
cp -f "$DIR/icons/hyperconnect-gpui.svg" "$ICON_DIR/hyperconnect-gpui.svg"
mkdir -p "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/256x256/apps"
cp -f "$DIR/icons/hyperconnect-gpui.png" "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/256x256/apps/hyperconnect-gpui.png"
cat > "$DESKTOP_DIR/hyperconnect-gpui.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=HyperConnect (GPUI)
Exec=$DIR/launch.sh
Icon=hyperconnect-gpui
Terminal=false
Categories=Utility;Network;
StartupWMClass=hyperconnect-gpui
EOF
chmod +x "$DESKTOP_DIR/hyperconnect-gpui.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$DESKTOP_DIR" || true
INSTALL
chmod 0755 "$OUT/install-desktop.sh"

cat > "$OUT/README.txt" <<'README'
HyperConnect GPUI (Linux)

Run ./launch.sh to start the client. The client starts the continuity daemon
automatically; both run as your user.

Runtime dependencies: GTK3, WebKitGTK 4.1, X11 or Wayland, Vulkan/EGL,
xkbcommon, fontconfig. On Debian/Ubuntu:
  sudo apt install libgtk-3-0 libwebkit2gtk-4.1-0 libxkbcommon0 \
    libwayland-client0 libx11-6 libvulkan1 libegl1 libgbm1 libdrm2 \
    libasound2t64 libnotify4 libsecret-1-0 fonts-noto-cjk
README

TAR="$DIR/${BUNDLE}.tar.gz"
tar -C "$STAGE" -czf "$TAR" "$BUNDLE"
echo "Built: $TAR"
