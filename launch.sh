#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
for candidate in \
  "${HYPERCONNECT_BIN:-}" \
  "$DIR/target/release/hyperconnect-gpui" \
  "$DIR/target/debug/hyperconnect-gpui" \
  "/opt/hyperconnect-gpui/hyperconnect-gpui"; do
  if [[ -n "$candidate" && -x "$candidate" ]]; then
    exec "$candidate" "$@"
  fi
done

echo "hyperconnect-gpui binary not found." >&2
echo "Build it first with: cargo build --release -p hyperconnect-gpui -p xiaomi-login-webkit -p mi-continuity-linux" >&2
exit 1
