#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$DIR"

HOST_ARCH="$(uname -m)"
if [[ "$HOST_ARCH" != "aarch64" && "$HOST_ARCH" != "arm64" ]]; then
  cat >&2 <<'EOF'
This project no longer cross-compiles a bundled Electron runtime.

Build the GPUI client on an ARM64 Linux host instead:
  cargo build --release -p hyperconnect-gpui -p xiaomi-login-webkit -p mi-continuity-linux

GTK3 / WebKitGTK 4.1 are native dependencies and should come from the target
distribution's package manager.
EOF
  exit 1
fi

cargo build --release -p hyperconnect-gpui -p xiaomi-login-webkit -p mi-continuity-linux
echo "ARM64 binaries are in target/release/."
