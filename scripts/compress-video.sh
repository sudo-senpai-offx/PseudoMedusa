#!/usr/bin/env bash
# compress-video.sh — SDM439-safe video compression via native ffmpeg (Termux)
# Software encoding, 2 threads, stays under ~80 MB RSS. Browser WASM would get
# LMK-killed on files over ~50 MB on a 3 GB device.
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "Usage: $0 <input.mp4> <output.mp4> [crf=30]"
  exit 1
fi

INPUT="$1"
OUTPUT="$2"
CRF="${3:-30}"

ffmpeg -hide_banner -loglevel error \
  -threads 2 \
  -i "$INPUT" \
  -c:v libx264 -preset fast -crf "$CRF" \
  -c:a aac -b:a 96k -ac 2 \
  -movflags +faststart \
  "$OUTPUT"

echo "Done: $OUTPUT"
