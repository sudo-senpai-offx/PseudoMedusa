#!/usr/bin/env bash
# extract-audio.sh — pull MP3 from any video/file via native ffmpeg (Termux)
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "Usage: $0 <input> <output.mp3>"
  exit 1
fi

ffmpeg -hide_banner -loglevel error -threads 2 -i "$1" -vn -c:a libmp3lame -q:a 4 "$2"

echo "Done: $2"
