#!/usr/bin/env bash
# Renders assets/icon/tomo.svg to PNG sizes (Linux hicolor, window icon)
# and a Windows .ico. Needs ffmpeg built with librsvg; ImageMagick for .ico.
set -euo pipefail
cd "$(dirname "$0")/../assets/icon"
for s in 16 24 32 48 64 128 256 512 1024; do
  ffmpeg -loglevel error -y -i tomo.svg -vf "scale=${s}:${s}:flags=lanczos" "tomo-${s}.png"
done
if command -v convert >/dev/null; then
  convert tomo-16.png tomo-24.png tomo-32.png tomo-48.png tomo-64.png tomo-256.png tomo.ico
fi
echo done
