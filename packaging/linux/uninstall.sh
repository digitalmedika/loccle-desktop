#!/usr/bin/env bash
set -euo pipefail

PREFIX="${PREFIX:-$HOME/.local}"

rm -f "$PREFIX/bin/loccle-desktop"
rm -f "$PREFIX/share/applications/loccle-desktop.desktop"
rm -f "$PREFIX/share/icons/hicolor/scalable/apps/loccle-desktop.svg"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$PREFIX/share/applications" >/dev/null 2>&1 || true
fi

echo "Removed Loccle Desktop from $PREFIX"
echo "Workspace history in \${XDG_DATA_HOME:-\$HOME/.local/share}/loccle-desktop was preserved."
