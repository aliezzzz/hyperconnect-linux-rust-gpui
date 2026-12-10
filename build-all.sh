#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$DIR"

ARCH_MODE="${TARGET_ARCH:-$(uname -m)}"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch) ARCH_MODE="$2"; shift 2 ;;
    --arch=*) ARCH_MODE="${1#*=}"; shift ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
  esac
done

case "$ARCH_MODE" in
  all) ARCH_MODE="$(uname -m)" ;;
  x86_64|amd64|x64|aarch64|arm64) ;;
  *) echo "Unsupported --arch value: $ARCH_MODE (expected amd64, arm64, or all)" >&2; exit 1 ;;
esac

chmod +x build-deb.sh build-rpm.sh build-arch.sh build-appimage.sh build-tarball.sh

echo "==> [1/5] Building .deb"
./build-deb.sh --arch "$ARCH_MODE"

echo "==> [2/5] Building .rpm"
if command -v rpmbuild >/dev/null 2>&1; then
  ./build-rpm.sh --arch "$ARCH_MODE"
else
  echo "Skipped .rpm (rpmbuild not found)"
fi

echo "==> [3/5] Building Arch package"
if tar --help 2>&1 | grep -q -- '--zstd'; then
  ./build-arch.sh --arch "$ARCH_MODE"
else
  echo "Skipped Arch package (tar --zstd not supported)"
fi

echo "==> [4/5] Building .tar.gz"
./build-tarball.sh --arch "$ARCH_MODE"

echo "==> [5/5] Building .AppImage"
./build-appimage.sh --arch "$ARCH_MODE"

echo "=== Build outputs ==="
ls -lh hyperconnect-gpui_*.deb hyperconnect-gpui-*.rpm hyperconnect-gpui-*.pkg.tar.zst hyperconnect-gpui-*.tar.gz HyperConnect-GPUI-*.AppImage 2>/dev/null || true
