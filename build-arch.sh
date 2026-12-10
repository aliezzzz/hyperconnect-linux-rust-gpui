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
  x86_64|amd64|x64) ARCH="x86_64" ;;
  aarch64|arm64) ARCH="aarch64" ;;
  *) echo "Unsupported architecture: $RAW_ARCH" >&2; exit 1 ;;
esac
HOST_ARCH="$(uname -m)"
if [[ "$ARCH" != "$HOST_ARCH" && ! ( "$HOST_ARCH" == "amd64" && "$ARCH" == "x86_64" ) && ! ( "$HOST_ARCH" == "arm64" && "$ARCH" == "aarch64" ) ]]; then
  echo "Error: native packaging only: requested $ARCH on $HOST_ARCH host." >&2
  exit 1
fi

cd "$DIR"
cargo build --release -p hyperconnect-gpui -p xiaomi-login-webkit -p mi-continuity-linux

STAGE="$(mktemp -d /tmp/hyperconnect-gpui-arch.XXXXXX)"
trap 'rm -rf "$STAGE"' EXIT
ROOT="$STAGE/root"
mkdir -p "$ROOT/opt/hyperconnect-gpui" "$ROOT/usr/bin" \
  "$ROOT/usr/share/applications" "$ROOT/usr/share/icons/hicolor/scalable/apps" \
  "$ROOT/usr/share/icons/hicolor/256x256/apps" \
  "$ROOT/usr/share/licenses/hyperconnect-gpui"

install -m755 target/release/hyperconnect-gpui "$ROOT/opt/hyperconnect-gpui/hyperconnect-gpui"
install -m755 target/release/xiaomi-login-webkit "$ROOT/opt/hyperconnect-gpui/xiaomi-login-webkit"
install -m755 target/release/mi-continuity-linux "$ROOT/opt/hyperconnect-gpui/mi-continuity-linux"
install -m644 LICENSE "$ROOT/usr/share/licenses/hyperconnect-gpui/LICENSE"
install -m644 assets/hyperconnect-gpui.svg "$ROOT/usr/share/icons/hicolor/scalable/apps/hyperconnect-gpui.svg"
install -m644 assets/hyperconnect-gpui.png "$ROOT/usr/share/icons/hicolor/256x256/apps/hyperconnect-gpui.png"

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

cat > "$ROOT/.PKGINFO" <<PKGINFO
pkgname = hyperconnect-gpui
pkgbase = hyperconnect-gpui
pkgver = ${PKG_VER}-1
pkgdesc = Xiaomi HyperConnect continuity client for Linux
url = https://github.com/aliezzzz/hyperconnect-linux-rust-gpui
builddate = $(date +%s)
packager = HyperConnect GPUI contributors
size = $(du -sb "$ROOT" | cut -f1)
arch = ${ARCH}
license = custom
depend = gtk3
depend = webkit2gtk-4.1
depend = libxkbcommon
depend = libxkbcommon-x11
depend = wayland
depend = libx11
depend = vulkan-icd-loader
depend = libglvnd
depend = mesa
depend = libdrm
depend = alsa-lib
depend = libnotify
depend = libsecret
depend = xdg-utils
depend = fontconfig
depend = ca-certificates
PKGINFO

OUT="$DIR/hyperconnect-gpui-${PKG_VER}-1-${ARCH}.pkg.tar.zst"
(cd "$ROOT" && tar --zstd -cf "$OUT" .PKGINFO opt usr)
echo "Built: $OUT"
