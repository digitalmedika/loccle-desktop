#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"

install -Dm755 "$SCRIPT_DIR/bin/loccle-desktop" "$PREFIX/bin/loccle-desktop"
install -Dm644 "$SCRIPT_DIR/share/applications/loccle-desktop.desktop" "$PREFIX/share/applications/loccle-desktop.desktop"
install -Dm644 "$SCRIPT_DIR/share/icons/hicolor/scalable/apps/loccle-desktop.svg" "$PREFIX/share/icons/hicolor/scalable/apps/loccle-desktop.svg"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$PREFIX/share/applications" >/dev/null 2>&1 || true
fi

echo "Installed Loccle Desktop to $PREFIX/bin/loccle-desktop"
if [[ ":$PATH:" != *":$PREFIX/bin:"* ]]; then
    echo "Note: add $PREFIX/bin to your PATH to launch 'loccle-desktop' from a terminal."
fi
echo ""
"$PREFIX/bin/loccle-desktop" --check-deps
