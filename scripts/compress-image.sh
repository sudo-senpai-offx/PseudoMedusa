#!/usr/bin/env bash
# compress-image.sh — strip EXIF + resize/compress via ImageMagick (Termux)
# Falls back to vips if available.
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "Usage: $0 <input.jpg> <output.webp> [max_dim=1600]"
  exit 1
fi

INPUT="$1"
OUTPUT="$2"
MAX="${3:-1600}"

if command -v magick >/dev/null 2>&1; then
  magick "$INPUT" -strip -auto-orient -resize "${MAX}x${MAX}>" -quality 82 "$OUTPUT"
elif command -v convert >/dev/null 2>&1; then
  convert "$INPUT" -strip -auto-orient -resize "${MAX}x${MAX}>" -quality 82 "$OUTPUT"
elif command -v vips >/dev/null 2>&1; then
  vips copy "$INPUT" "$OUTPUT" --Q 82
else
  echo "No imagemagick/vips found. Run: pkg install imagemagick libvips" >&2
  exit 1
fi

echo "Done: $OUTPUT"
