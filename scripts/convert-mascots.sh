#!/bin/sh
# Converts the yokai mp4 loops in assets/mascots/ into the app format
# (AGENTS.md §5.4): animated WebP, 600×400, 12 fps, looping, paper lightened
# and edges faded to white. Matches the treatment of the tanuki_*.webp clips.
#   scripts/convert-mascots.sh kitsune kappa baku rabbit
set -eu
cd "$(dirname "$0")/../assets/mascots"
fade='clip((hypot((X-W/2)/(W/2),(Y-H/2)/(H/2))-0.78)/0.30,0,1)'
vf="fps=12,crop=972:648:(in_w-972)/2:(in_h-648)/2,scale=600:400:flags=lanczos,\
colorlevels=rimax=0.925:gimax=0.898:bimax=0.835,format=gbrp,\
geq=r='r(X,Y)+(255-r(X,Y))*$fade':g='g(X,Y)+(255-g(X,Y))*$fade':b='b(X,Y)+(255-b(X,Y))*$fade'"
for y in "$@"; do
  for state in idle focus shortbreak longbreak; do
    case $state in
      idle) pat="$y?idle.mp4" ;;
      focus) pat="$y?focus.mp4" ;;
      shortbreak) pat="$y?short?break.mp4" ;;
      longbreak) pat="$y?long?break.mp4" ;;
    esac
    src=$(ls $pat 2>/dev/null | head -1)
    [ -n "$src" ] || { echo "missing $pat" >&2; continue; }
    ffmpeg -v error -y -i "$src" -vf "$vf" -an -c:v libwebp -loop 0 -q:v 55 \
      -compression_level 6 "${y}_${state}.webp"
    echo "${y}_${state}.webp"
  done
done
