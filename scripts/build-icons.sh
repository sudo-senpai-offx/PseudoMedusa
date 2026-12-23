#!/usr/bin/env bash
# build-icons.sh — Generate raster PNG icons from icon.svg for Tauri v2 Linux bundler
# Requires: imagemagick (magick)
set -euo pipefail

ICON_DIR="src-tauri"
SRC="${ICON_DIR}/icon.svg"

if [[ ! -f "${SRC}" ]]; then
  echo "Error: ${SRC} not found"
  exit 1
fi

if ! command -v magick >/dev/null 2>&1; then
  echo "Error: magick (ImageMagick) not found. Install: sudo pacman -S imagemagick"
  exit 1
fi

echo "[icons] Generating raster PNGs from ${SRC}…"

# Tauri Linux bundler expects these raster sizes
magick "${SRC}" -resize 32x32 -background none "${ICON_DIR}/32x32.png"
magick "${SRC}" -resize 128x128 -background none "${ICON_DIR}/128x128.png"
magick "${SRC}" -resize 256x256 -background none "${ICON_DIR}/icon.png"

echo "[icons] Done:"
ls -lh "${ICON_DIR}/32x32.png" "${ICON_DIR}/128x128.png" "${ICON_DIR}/icon.png"
