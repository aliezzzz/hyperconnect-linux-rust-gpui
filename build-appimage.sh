#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
PKG_VER="0.1.0"
RAW_ARCH="${TARGET_ARCH:-$(uname -m)}"
CACHE_DIR="$DIR/.build-cache"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch) RAW_ARCH="$2"; shift 2 ;;
    --arch=*) RAW_ARCH="${1#*=}"; shift ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
  esac
done

case "$RAW_ARCH" in
  x86_64|amd64|x64) APP_ARCH="x86_64" ;;
  aarch64|arm64) APP_ARCH="aarch64" ;;
  *) echo "Unsupported architecture: $RAW_ARCH" >&2; exit 1 ;;
esac

HOST_ARCH="$(uname -m)"
case "$HOST_ARCH" in
  x86_64|amd64) HOST_APP="x86_64" ;;
  aarch64|arm64) HOST_APP="aarch64" ;;
  *) echo "Unsupported host architecture: $HOST_ARCH" >&2; exit 1 ;;
esac
if [[ "$APP_ARCH" != "$HOST_APP" ]]; then
  echo "Error: native packaging only: requested $APP_ARCH on $HOST_APP host." >&2
  exit 1
fi

cd "$DIR"
cargo build --release -p hyperconnect-gpui -p xiaomi-login-webkit -p mi-continuity-linux

STAGE="$(mktemp -d /tmp/hyperconnect-gpui-appimage.XXXXXX)"
trap 'rm -rf "$STAGE"' EXIT
APPDIR="$STAGE/AppDir"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" \
  "$APPDIR/usr/share/icons/hicolor/scalable/apps" \
  "$APPDIR/usr/share/icons/hicolor/256x256/apps"

install -m755 target/release/hyperconnect-gpui "$APPDIR/usr/bin/hyperconnect-gpui"
install -m755 target/release/xiaomi-login-webkit "$APPDIR/usr/bin/xiaomi-login-webkit"
install -m755 target/release/mi-continuity-linux "$APPDIR/usr/bin/mi-continuity-linux"
install -m644 LICENSE "$APPDIR/LICENSE"
install -m644 assets/hyperconnect-gpui.svg "$APPDIR/hyperconnect-gpui.svg"
install -m644 assets/hyperconnect-gpui.svg "$APPDIR/usr/share/icons/hicolor/scalable/apps/hyperconnect-gpui.svg"
install -m644 assets/hyperconnect-gpui.png "$APPDIR/hyperconnect-gpui.png"
install -m644 assets/hyperconnect-gpui.png "$APPDIR/usr/share/icons/hicolor/256x256/apps/hyperconnect-gpui.png"

cat > "$APPDIR/hyperconnect-gpui.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=HyperConnect (GPUI)
Exec=hyperconnect-gpui
Icon=hyperconnect-gpui
Terminal=false
Categories=Utility;Network;
StartupWMClass=hyperconnect-gpui
DESKTOP
cp "$APPDIR/hyperconnect-gpui.desktop" "$APPDIR/usr/share/applications/hyperconnect-gpui.desktop"

cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export PATH="$HERE/usr/bin:$PATH"
exec "$HERE/usr/bin/hyperconnect-gpui" "$@"
APPRUN
chmod 0755 "$APPDIR/AppRun"

mkdir -p "$CACHE_DIR"
APPIMAGETOOL="${APPIMAGETOOL:-$CACHE_DIR/appimagetool-${APP_ARCH}.AppImage}"
if [[ ! -x "$APPIMAGETOOL" ]]; then
  URL="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${APP_ARCH}.AppImage"
  echo "Downloading $URL"
  curl -fL --retry 3 -o "$APPIMAGETOOL" "$URL"
  chmod +x "$APPIMAGETOOL"
fi

OUT="$DIR/HyperConnect-GPUI-${PKG_VER}-${APP_ARCH}.AppImage"
ARCH="$APP_ARCH" "$APPIMAGETOOL" "$APPDIR" "$OUT" >/dev/null
echo "Built: $OUT"
echo "Note: WebKitGTK/GTK3 are runtime dependencies and are not bundled in this AppImage."
