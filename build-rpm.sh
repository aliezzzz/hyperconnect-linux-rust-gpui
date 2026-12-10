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
  x86_64|amd64|x64) RPM_ARCH="x86_64" ;;
  aarch64|arm64) RPM_ARCH="aarch64" ;;
  *) echo "Unsupported architecture: $RAW_ARCH" >&2; exit 1 ;;
esac
HOST_ARCH="$(uname -m)"
if [[ "$RPM_ARCH" != "$HOST_ARCH" && ! ( "$HOST_ARCH" == "amd64" && "$RPM_ARCH" == "x86_64" ) && ! ( "$HOST_ARCH" == "arm64" && "$RPM_ARCH" == "aarch64" ) ]]; then
  echo "Error: native packaging only: requested $RPM_ARCH on $HOST_ARCH host." >&2
  exit 1
fi
if ! command -v rpmbuild >/dev/null 2>&1; then
  echo "Error: rpmbuild not found." >&2
  exit 1
fi

cd "$DIR"
cargo build --release -p hyperconnect-gpui -p xiaomi-login-webkit -p mi-continuity-linux

TOP="$(mktemp -d /tmp/hyperconnect-gpui-rpm.XXXXXX)"
trap 'rm -rf "$TOP"' EXIT
mkdir -p "$TOP"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}

cat > "$TOP/SPECS/hyperconnect-gpui.spec" <<SPEC
Name:           hyperconnect-gpui
Version:        $PKG_VER
Release:        1%{?dist}
Summary:        Xiaomi HyperConnect continuity client for Linux
License:        Proprietary
BuildArch:      $RPM_ARCH
Requires:       gtk3
Requires:       webkit2gtk4.1
Requires:       xkbcommon
Requires:       libxkbcommon-x11
Requires:       wayland
Requires:       libX11
Requires:       vulkan-loader
Requires:       mesa-libEGL
Requires:       mesa-libgbm
Requires:       libdrm
Requires:       alsa-lib
Requires:       libnotify
Requires:       libsecret
Requires:       xdg-utils
Requires:       fontconfig
Requires:       ca-certificates
Recommends:     google-noto-sans-cjk-fonts

%description
Native GPUI client for Xiaomi HyperConnect: account login, LAN device
discovery, two-way file transfer and cross-device clipboard.

%install
mkdir -p %{buildroot}/opt/hyperconnect-gpui
mkdir -p %{buildroot}/usr/bin
mkdir -p %{buildroot}/usr/share/applications
mkdir -p %{buildroot}/usr/share/icons/hicolor/scalable/apps
mkdir -p %{buildroot}/usr/share/icons/hicolor/256x256/apps
mkdir -p %{buildroot}/usr/share/licenses/hyperconnect-gpui
install -m755 $DIR/target/release/hyperconnect-gpui %{buildroot}/opt/hyperconnect-gpui/hyperconnect-gpui
install -m755 $DIR/target/release/xiaomi-login-webkit %{buildroot}/opt/hyperconnect-gpui/xiaomi-login-webkit
install -m755 $DIR/target/release/mi-continuity-linux %{buildroot}/opt/hyperconnect-gpui/mi-continuity-linux
install -m644 $DIR/LICENSE %{buildroot}/usr/share/licenses/hyperconnect-gpui/LICENSE
install -m644 $DIR/assets/hyperconnect-gpui.svg %{buildroot}/usr/share/icons/hicolor/scalable/apps/hyperconnect-gpui.svg
/usr/share/icons/hicolor/256x256/apps/hyperconnect-gpui.png
/usr/share/licenses/hyperconnect-gpui/LICENSE
install -m644 $DIR/assets/hyperconnect-gpui.png %{buildroot}/usr/share/icons/hicolor/256x256/apps/hyperconnect-gpui.png
/usr/share/licenses/hyperconnect-gpui/LICENSE
cat > %{buildroot}/usr/bin/hyperconnect-gpui <<'WRAPPER'
#!/usr/bin/env bash
exec /opt/hyperconnect-gpui/hyperconnect-gpui "\$@"
WRAPPER
chmod 0755 %{buildroot}/usr/bin/hyperconnect-gpui
cat > %{buildroot}/usr/share/applications/hyperconnect-gpui.desktop <<'DESKTOP'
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
chmod 0644 %{buildroot}/usr/share/applications/hyperconnect-gpui.desktop

%files
/opt/hyperconnect-gpui
/usr/bin/hyperconnect-gpui
/usr/share/applications/hyperconnect-gpui.desktop
/usr/share/icons/hicolor/scalable/apps/hyperconnect-gpui.svg
/usr/share/icons/hicolor/256x256/apps/hyperconnect-gpui.png
/usr/share/licenses/hyperconnect-gpui/LICENSE

%post
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t /usr/share/icons/hicolor || true
fi

%preun
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
SPEC

rpmbuild -bb --define "_topdir $TOP" "$TOP/SPECS/hyperconnect-gpui.spec" >/dev/null
RPM_FILE="$(find "$TOP/RPMS" -type f -name '*.rpm' | head -n1)"
cp -f "$RPM_FILE" "$DIR/"
echo "Built: $DIR/$(basename "$RPM_FILE")"
