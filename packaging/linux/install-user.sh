#!/usr/bin/env bash
# Installs the release build, its icon and desktop entry for the current user.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
share="${XDG_DATA_HOME:-$HOME/.local/share}"
install -Dm755 "$root/target/release/tomo" "$HOME/.local/bin/tomo"
for s in 16 24 32 48 64 128 256 512; do
  install -Dm644 "$root/assets/icon/tomo-$s.png" "$share/icons/hicolor/${s}x${s}/apps/io.github.roo7690.Tomo.png"
done
install -Dm644 "$root/assets/icon/tomo.svg" "$share/icons/hicolor/scalable/apps/io.github.roo7690.Tomo.svg"
install -Dm644 "$root/packaging/linux/io.github.roo7690.Tomo.desktop" "$share/applications/io.github.roo7690.Tomo.desktop"
gtk-update-icon-cache -q "$share/icons/hicolor" 2>/dev/null || true
update-desktop-database -q "$share/applications" 2>/dev/null || true
echo "Installed. Launch Tomo from the app menu or run ~/.local/bin/tomo"
